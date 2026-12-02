#![cfg(unix)] // drives tmux and fake sh agents
//! tmux turns `.` into `_` in session names, so conversations in folders `my.proj` and `my_proj` used to get one
//! session name between them: the second failed to start ("duplicate session"), and keys meant for one could reach
//! the other. Runs against an isolated `shifu-app-…` server.
use shifu::{agent, app_session};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::Duration;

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

#[test]
fn folders_differing_only_by_dot_and_underscore_get_separate_sessions() {
    if std::env::var_os("SHIFU_COLLISION_TEST_CHILD").is_none() {
        let dir = std::env::temp_dir().join(format!("shifu-collision-{}", std::process::id()));
        fs::create_dir_all(dir.join("bin")).unwrap();
        // The "terminal" conversations run this instead of a login shell: it echoes what is typed into it.
        let shell = dir.join("bin/echo-shell");
        fs::write(&shell, "#!/bin/sh\nexec cat\n").unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        let socket = format!("shifu-app-collision-{}", std::process::id());
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "folders_differing_only_by_dot_and_underscore_get_separate_sessions", "--nocapture"])
            .env("SHIFU_COLLISION_TEST_CHILD", "1")
            .env("SHIFU_HOME", &dir)
            .env("SHIFU_SOCKET", &socket)
            .env("SHIFU_APP_SHIFU", env!("CARGO_BIN_EXE_shifu"))
            .env("SHELL", &shell)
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
    let cfg = app_session::cli_config();
    let dotted = home.join("a/my.proj");
    let underscored = home.join("b/my_proj");
    fs::create_dir_all(&dotted).unwrap();
    fs::create_dir_all(&underscored).unwrap();

    // 1. Both start, each in a session of its own.
    let first = app_session::create_agent(&cfg, "terminal", dotted.to_str().unwrap(), None, None).unwrap();
    let second = app_session::create_agent(&cfg, "terminal", underscored.to_str().unwrap(), None, None)
        .expect("the second conversation could not start");
    assert_eq!(first, "terminal-my.proj");
    assert_eq!(second, "terminal-my_proj-2");
    assert_ne!(app_session::session_name(&first), app_session::session_name(&second));
    let first_pane = agent::load(&first).unwrap().unwrap().pane_id.unwrap();
    let second_pane = agent::load(&second).unwrap().unwrap().pane_id.unwrap();
    assert_ne!(first_pane, second_pane);
    assert!(has_session(&socket, &app_session::session_name(&first)));
    assert!(has_session(&socket, &app_session::session_name(&second)));

    // 2. Two records that already share a session name (made before names were kept apart): `old.x` has exited,
    // its pane is gone, while `old_x` lives in session `old_x`. Keys for `old.x` must not reach `old_x`.
    let mut exited = agent::load(&first).unwrap().unwrap();
    exited.name = "terminal-old.x".into();
    exited.pane_id = Some("%9999".into());
    agent::save(&exited).unwrap();
    let bystander = tmux(&socket, &["new-session", "-d", "-P", "-F", "#{pane_id}", "-s", "terminal-old_x", "cat"]);
    assert!(bystander.starts_with('%'), "{bystander}");
    assert!(app_session::send_shift_enter("terminal-old.x").is_err(), "keys sent into another conversation's session");
    assert!(app_session::leave_scroll("terminal-old.x").is_err());
    // An unsafe name is refused before tmux is asked anything.
    assert!(app_session::send_shift_enter("..").is_err());
    assert!(app_session::leave_scroll("../x").is_err());

    // 3. A conversation in its own session still gets its keys.
    app_session::send_shift_enter(&first).unwrap();
    app_session::leave_scroll(&first).unwrap();
    let screen = |pane: &str| tmux(&socket, &["capture-pane", "-p", "-t", pane]);
    let mut got = String::new();
    for _ in 0..50 {
        got = screen(&first_pane);
        if got.contains("13;2u") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(got.contains("13;2u"), "Shift+Enter did not reach {first}: {got:?}");
    assert!(!screen(&bystander).contains("13;2u"), "Shift+Enter reached the other conversation");
    assert!(!screen(&second_pane).contains("13;2u"));
}
