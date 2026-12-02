#![cfg(unix)] // drives tmux and fake sh agents
//! Conversations started on the desktop app's tmux server live in sessions of their own name, which is how the app
//! opens them. `shifu new` run inside the app used to put them in the terminal workbench's `shifu` session instead,
//! where the app failed with "can't find session". Runs against an isolated `shifu-app-…` server.
use shifu::{agent, app_session, tmux::Tmux};
use std::fs;
use std::process::Command;

fn tmux(socket: &str, args: &[&str]) -> String {
    let out = Command::new(shifu::tmux::find_tmux_bin()).arg("-L").arg(socket).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn has_session(socket: &str, name: &str) -> bool {
    Command::new(shifu::tmux::find_tmux_bin())
        .args(["-L", socket, "has-session", "-t", &format!("={name}")])
        .status()
        .unwrap()
        .success()
}

/// A pane's process in the test above; does nothing in a normal run.
#[test]
fn sleeper() {
    if std::env::var_os("SHIFU_TEST_SLEEPER").is_some() {
        // Running now, so the pane's process shows this environment (SHIFU_ID), not the one before exec.
        if let Some(ready) = std::env::var_os("SHIFU_TEST_SLEEPER_READY") {
            fs::write(ready, "").unwrap();
        }
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
}

#[test]
fn app_conversations_get_their_own_session() {
    if std::env::var_os("SHIFU_APP_NEW_TEST_CHILD").is_none() {
        let dir = std::env::temp_dir().join(format!("shifu-app-new-{}", std::process::id()));
        fs::create_dir_all(dir.join("project")).unwrap();
        let socket = format!("shifu-app-test-{}", std::process::id());
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app_conversations_get_their_own_session", "--nocapture"])
            .env("SHIFU_APP_NEW_TEST_CHILD", "1")
            .env("SHIFU_HOME", &dir)
            .env("SHIFU_SOCKET", &socket)
            .env("SHIFU_APP_SHIFU", env!("CARGO_BIN_EXE_shifu"))
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .output()
            .unwrap();
        let _ = Command::new(shifu::tmux::find_tmux_bin()).args(["-L", &socket, "kill-server"]).output();
        fs::remove_dir_all(&dir).unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        return;
    }

    let home = agent::shifu_home();
    let socket = std::env::var("SHIFU_SOCKET").unwrap();
    let project = home.join("project").canonicalize().unwrap();
    let project = project.to_str().unwrap();
    // The workbench's session is already on this server, as it was on the Mac where this went wrong.
    tmux(&socket, &["-f", "/dev/null", "new-session", "-d", "-s", "shifu", "-n", "home", "sleep 600"]);

    // 1. `shifu new` from inside the app: its own session, not a window in `shifu`.
    let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(["new", "terminal", project]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let started = agent::list().0.into_iter().find(|a| a.command == "terminal").expect("a record for the new conversation");
    assert!(has_session(&socket, &started.name), "no session named {}", started.name);
    assert_eq!(tmux(&socket, &["list-windows", "-t", "=shifu", "-F", "#{window_name}"]), "home");
    let tmux_here = Tmux::from_env();
    let (_, pane) = app_session::attachment_target(&tmux_here, &started).unwrap();
    assert_eq!(Some(&pane), started.pane_id.as_ref());

    // 2. One already in the workbench's session (made by an older `shifu new`), with its sidebar beside it.
    let fake_shifu = home.join("bin/shifu");
    fs::create_dir_all(fake_shifu.parent().unwrap()).unwrap();
    fs::write(&fake_shifu, "#!/bin/sh\nexec sleep 600\n").unwrap();
    fs::set_permissions(&fake_shifu, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let sidebar = format!("'{}' sidebar", fake_shifu.display());
    let workbench_window = |name: &str| {
        // As `open_agent_window` starts one: named after the conversation, SHIFU_ID in its environment.
        let id = format!("SHIFU_ID={name}");
        // The pane runs this test program as a sleeper (`sleeper`): macOS does not show the environment of its own
        // system binaries such as /bin/sleep, while an agent's process (node, codex) shows it like this one.
        let sleeper = format!("'{}' --exact sleeper --nocapture", std::env::current_exe().unwrap().display());
        let ready = home.join(format!("sleeper-ready-{name}"));
        let ready_var = format!("SHIFU_TEST_SLEEPER_READY={}", ready.display());
        let created = tmux(&socket, &["new-window", "-d", "-P", "-F", "#{window_id} #{pane_id}", "-t", "=shifu:", "-n", name, "-e", &id, "-e", "SHIFU_TEST_SLEEPER=1", "-e", &ready_var, &sleeper]);
        // Until the sleeper runs, the pane's process can still be tmux's fork without SHIFU_ID (seen on Linux).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready.exists() {
            assert!(std::time::Instant::now() < deadline, "the sleeper in {name} did not start");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (window, pane) = created.split_once(' ').unwrap();
        (window.to_string(), pane.to_string())
    };
    let (old_window, moved_pane) = workbench_window("moved");
    let (old_window, moved_pane) = (old_window.as_str(), moved_pane.as_str());
    tmux(&socket, &["split-window", "-h", "-b", "-t", moved_pane, &sidebar]);
    let mut moved = started.clone();
    moved.name = "moved".into();
    moved.pane_id = Some(moved_pane.to_string());
    moved.window_id = Some(old_window.to_string());
    agent::save(&moved).unwrap();
    let (_, pane) = app_session::attachment_target(&tmux_here, &moved).unwrap();
    assert_eq!(pane, moved_pane);
    assert!(has_session(&socket, "moved"));
    assert_eq!(tmux(&socket, &["list-windows", "-t", "=moved", "-F", "#{window_id}"]).lines().count(), 1, "placeholder window left");
    assert_eq!(tmux(&socket, &["list-windows", "-t", "=shifu", "-F", "#{window_name}"]), "home", "sidebar-only window left behind");
    let saved = agent::load("moved").unwrap().unwrap();
    assert_eq!(saved.window_id.unwrap(), tmux(&socket, &["display-message", "-p", "-t", moved_pane, "#{window_id}"]));

    // 4. Only the workbench's own sidebar is cleared away: any other pane left in the old window stays.
    let (_, kept_pane) = workbench_window("kept");
    let neighbour = tmux(&socket, &["split-window", "-h", "-P", "-F", "#{pane_id}", "-t", &kept_pane, "sh -c 'sleep 603' notes sidebar"]);
    let mut kept = started.clone();
    kept.name = "kept".into();
    kept.pane_id = Some(kept_pane.clone());
    agent::save(&kept).unwrap();
    app_session::attachment_target(&tmux_here, &kept).unwrap();
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &neighbour, "#{session_name}"]), "shifu", "a non-sidebar pane was killed");

    // 5. The record changed before the lock (a launch after a tmux restart cleared its pane): nothing moves.
    let (_, stale_pane) = workbench_window("cleared");
    let mut cleared = started.clone();
    cleared.name = "cleared".into();
    cleared.pane_id = None;
    agent::save(&cleared).unwrap();
    let snapshot = agent::Agent { pane_id: Some(stale_pane.clone()), ..cleared.clone() };
    assert!(!app_session::reclaim_moved(&tmux_here, &snapshot).unwrap());
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &stale_pane, "#{session_name}"]), "shifu");

    // 6. A pane two records claim (left from an earlier restart) is not taken by either.
    let (_, shared_pane) = workbench_window("shared");
    for claimant in ["claim-one", "claim-two"] {
        let mut claim = started.clone();
        claim.name = claimant.into();
        claim.pane_id = Some(shared_pane.clone());
        agent::save(&claim).unwrap();
    }
    assert!(!app_session::reclaim_moved(&tmux_here, &agent::load("claim-one").unwrap().unwrap()).unwrap());
    assert!(!has_session(&socket, "claim-one"));
    for claimant in ["claim-one", "claim-two"] {
        agent::remove(claimant).unwrap();
    }

    // 6b. A name with a period, in a window the workbench's split renamed: still its own pane, so it moves.
    let (split_window, split_pane) = workbench_window("terminal-demo.repo");
    tmux(&socket, &["rename-window", "-t", &split_window, "peer + moved"]);
    let mut dotted = started.clone();
    dotted.name = "terminal-demo.repo".into();
    dotted.pane_id = Some(split_pane.clone());
    agent::save(&dotted).unwrap();
    app_session::attachment_target(&tmux_here, &dotted).unwrap();
    assert!(has_session(&socket, "terminal-demo_repo"));

    // 7. Close of a conversation still in the workbench ends its own pane, not just its record.
    let (_, closing_pane) = workbench_window("closing");
    let mut closing = started.clone();
    closing.name = "closing".into();
    closing.pane_id = Some(closing_pane.clone());
    agent::save(&closing).unwrap();
    app_session::kill_agent("closing").unwrap();
    assert!(agent::load("closing").unwrap().is_none());
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &closing_pane, "#{pane_id}"]), "", "the closed conversation's pane still runs");

    // 6c. A stale record whose id a restarted server gave to the workbench's home pane: no SHIFU_ID of its own, so
    //     it is not taken.
    let home_pane = tmux(&socket, &["list-panes", "-t", "=shifu:home", "-F", "#{pane_id}"]);
    let mut legacy = started.clone();
    legacy.name = "legacy".into();
    legacy.pane_id = Some(home_pane.clone());
    agent::save(&legacy).unwrap();
    assert!(!app_session::reclaim_moved(&tmux_here, &legacy).unwrap());
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &home_pane, "#{session_name}"]), "shifu");
    agent::remove("legacy").unwrap();

    // 7c. `x.y` and `x_y` share the session name `x_y`. Closing `x_y` while that session holds `x.y` ends nothing.
    let (_, dotted_pane) = workbench_window("x.y");
    let mut xy_dot = started.clone();
    xy_dot.name = "x.y".into();
    xy_dot.pane_id = Some(dotted_pane.clone());
    agent::save(&xy_dot).unwrap();
    app_session::attachment_target(&tmux_here, &xy_dot).unwrap();
    let (_, under_pane) = workbench_window("x_y");
    let mut xy_under = started.clone();
    xy_under.name = "x_y".into();
    xy_under.pane_id = Some(under_pane.clone());
    agent::save(&xy_under).unwrap();
    assert!(app_session::kill_agent("x_y").is_err());
    assert!(agent::load("x_y").unwrap().is_some() && agent::load("x.y").unwrap().is_some());
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &dotted_pane, "#{session_name}"]), "x_y", "x.y's session was ended");
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &under_pane, "#{pane_id}"]), under_pane);

    // A stale alias must not end the live pane even when both names normalize to its session name.
    xy_under.pane_id = Some(dotted_pane.clone());
    agent::save(&xy_under).unwrap();
    let alias_close = app_session::kill_agent("x_y");
    let alias_kept = agent::load("x_y").unwrap().is_some() && agent::load("x.y").unwrap().is_some()
        && has_session(&socket, "x_y");

    // An exited legacy pane has no process identity left to inspect. Dismiss its record without taking the pane.
    let dead_pane = tmux(&socket, &["new-window", "-d", "-P", "-F", "#{pane_id}", "-t", "=shifu:", "sleep 600"]);
    tmux(&socket, &["set-option", "-p", "-t", &dead_pane, "remain-on-exit", "on"]);
    tmux(&socket, &["respawn-pane", "-k", "-t", &dead_pane, "exit 0"]);
    for _ in 0..100 {
        if tmux(&socket, &["display-message", "-p", "-t", &dead_pane, "#{pane_dead}"]) == "1" { break; }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &dead_pane, "#{pane_dead}"]), "1");
    let mut dead = started.clone();
    dead.name = "exited-legacy".into();
    dead.pane_id = Some(dead_pane.clone());
    agent::save(&dead).unwrap();
    let dead_close = app_session::kill_agent(&dead.name);
    let dead_removed = agent::load(&dead.name).unwrap().is_none();
    let dead_preserved = tmux(&socket, &["display-message", "-p", "-t", &dead_pane, "#{pane_dead} #{session_name}"]) == "1 shifu";
    assert!(alias_close.is_err() && alias_kept && dead_close.is_ok() && dead_removed && dead_preserved,
        "alias close={alias_close:?}, alias kept={alias_kept}; dead close={dead_close:?}, record removed={dead_removed}, pane preserved={dead_preserved}");

    // 7d. Stock shells (an older terminal conversation runs the system's own /bin/sh or /bin/zsh, whose environment
    //     macOS hides) carry no identity Shifu can read. Whether fresh, in a Split Right ("a + b"), or a newer shell
    //     that took over a stale record's pane id in the same second, the app neither moves nor ends one: Open and
    //     Close say where to keep using or close it, and the record stays.
    let shell_in = |window: &str, first: bool| -> String {
        let pane = if first {
            tmux(&socket, &["new-window", "-d", "-P", "-F", "#{pane_id}", "-t", "=shifu:", "-n", window, "/bin/sh"])
        } else {
            let target = tmux(&socket, &["list-panes", "-t", &format!("=shifu:{window}"), "-F", "#{pane_id}"]);
            tmux(&socket, &["split-window", "-d", "-P", "-F", "#{pane_id}", "-t", target.lines().next().unwrap(), "/bin/sh"])
        };
        tmux(&socket, &["set-option", "-p", "-t", &pane, "@shifu_status", "running"]);
        pane
    };
    let record_for = |name: &str, pane: &str, created_at: u64| {
        let mut r = started.clone();
        r.name = name.into();
        r.pane_id = Some(pane.into());
        r.created_at = created_at;
        agent::save(&r).unwrap();
        r
    };
    let now = agent::now_secs();
    let fresh = shell_in("legacy-term", true);
    let peer = shell_in("sh-peer + sh-proj", true);
    let split = shell_in("sh-peer + sh-proj", false);
    let taken_over = shell_in("old-term", true);
    record_for("sh-peer", &peer, now);
    for (name, pane) in [("legacy-term", &fresh), ("sh-proj", &split), ("old-term", &taken_over)] {
        let record = record_for(name, pane, now);
        let err = app_session::attachment_target(&tmux_here, &record).unwrap_err();
        let detail: serde_json::Value = serde_json::from_str(err.strip_prefix("workbench-only:").unwrap()).unwrap();
        assert_eq!((detail["name"].as_str(), detail["socket"].as_str()), (Some(name), Some(socket.as_str())));
        assert_eq!(detail["tmux"].as_str().map(std::path::PathBuf::from), Some(Tmux::from_env().bin().to_path_buf()));
        assert!(app_session::kill_agent(name).unwrap_err().starts_with("workbench-only:"), "{name}");
        assert!(agent::load(name).unwrap().is_some(), "{name}: Close kept the record");
        assert!(!has_session(&socket, name), "{name} was moved");
        assert_eq!(tmux(&socket, &["display-message", "-p", "-t", pane, "#{session_name}"]), "shifu", "{name} was moved or ended");
    }

    // 7g. A pane whose environment names another conversation is not taken, whatever its window says.
    let (_, someone_else) = workbench_window("not-mine");
    tmux(&socket, &["rename-window", "-t", &someone_else, "mine"]);
    let mine = record_for("mine", &someone_else, now);
    assert!(!app_session::reclaim_moved(&tmux_here, &mine).unwrap());

    // 7b. Close of a stale record naming another live conversation's pane ends nothing and keeps the record.
    let mut impostor = started.clone();
    impostor.name = "impostor".into();
    agent::save(&impostor).unwrap();
    assert!(app_session::kill_agent("impostor").is_err());
    assert!(agent::load("impostor").unwrap().is_some());
    assert!(has_session(&socket, &started.name), "Close ended another conversation");
    agent::remove("impostor").unwrap();

    // 8. The app's server under a name of its own (`SHIFU_APP_SOCKET`): its mark says it is the app's.
    let custom = format!("review-custom-desktop-{}", std::process::id());
    tmux(&custom, &["-f", "/dev/null", "new-session", "-d", "-s", "shifu", "-n", "home", "sleep 600"]);
    tmux(&custom, &["set-option", "-g", "@shifu_app", "1"]);
    let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(["new", "terminal", project]).env("SHIFU_SOCKET", &custom).output().unwrap();
    let custom_windows = tmux(&custom, &["list-windows", "-t", "=shifu", "-F", "#{window_name}"]);
    let custom_sessions = tmux(&custom, &["list-sessions", "-F", "#{session_name}"]);
    let _ = Command::new(shifu::tmux::find_tmux_bin()).args(["-L", &custom, "kill-server"]).output();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(custom_windows, "home", "workbench window made on the app's server");
    assert_eq!(custom_sessions.lines().count(), 2, "{custom_sessions}");

    // 3. A record naming another conversation's pane does not take it.
    let mut stale = started.clone();
    stale.name = "stale".into();
    assert!(app_session::attachment_target(&tmux_here, &stale).is_err());
    assert!(!has_session(&socket, "stale"));
    assert!(has_session(&socket, &started.name));
}
