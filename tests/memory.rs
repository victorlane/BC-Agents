#![cfg(unix)] // drives tmux and fake sh agents
//! Memory per conversation and closing idle ones to free it (#285), against a private tmux server: a pane whose
//! process starts children, measured the way `bca status` and the app measure it, then closed and left resumable.
//! Every agent here is a fake: this test program itself, sleeping in the pane.
use bca::{agent::{self, Agent, Kind}, app_session, memory, status::Status, tmux::Tmux};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn tmux(socket: &str, args: &[&str]) -> String {
    let out = Command::new(bca::tmux::find_tmux_bin()).arg("-L").arg(socket).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A pane's process in the tests below; does nothing in a normal run. Starts two children, as an agent starts MCP
/// servers, then sleeps. Runs as this test program because macOS does not show the environment (BCA_ID) of its
/// own binaries such as /bin/sleep.
#[test]
fn sleeper() {
    if std::env::var_os("BCA_TEST_SLEEPER").is_some() {
        if std::env::var_os("BCA_TEST_IGNORE_HUP").is_some() {
            // SAFETY: sets this process's own SIGHUP disposition, as an agent busy shutting down slowly would.
            unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        }
        let _kids: Vec<_> = (0..2).map(|_| Command::new("/bin/sleep").arg("600").spawn().unwrap()).collect();
        if let Some(ready) = std::env::var_os("BCA_TEST_SLEEPER_READY") {
            fs::write(ready, "").unwrap();
        }
        std::thread::sleep(Duration::from_secs(600));
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Starts conversation `name` in its own session on `socket`, as the app does, with the sleeper in its pane.
fn conversation(socket: &str, home: &Path, name: &str, status: Status, session: Option<&str>) -> (Agent, i32) {
    conversation_with(socket, home, name, status, session, false)
}

/// `stubborn`: its process ignores SIGHUP, so closing it has to wait and escalate.
fn conversation_with(socket: &str, home: &Path, name: &str, status: Status, session: Option<&str>, stubborn: bool) -> (Agent, i32) {
    let ready = home.join(format!("ready-{name}"));
    let sleeper = format!("'{}' --exact sleeper --nocapture", std::env::current_exe().unwrap().display());
    let created = tmux(socket, &[
        "new-session", "-d", "-P", "-F", "#{window_id} #{pane_id} #{pane_pid}", "-s", &app_session::session_name(name),
        "-e", &format!("BCA_ID={name}"), "-e", "BCA_TEST_SLEEPER=1",
        "-e", if stubborn { "BCA_TEST_IGNORE_HUP=1" } else { "BCA_TEST_QUIET=1" },
        "-e", &format!("BCA_TEST_SLEEPER_READY={}", ready.display()), &sleeper,
    ]);
    wait_for(&format!("the sleeper in {name} did not start"), || ready.exists());
    let mut words = created.split(' ');
    let (window, pane, pid) = (words.next().unwrap(), words.next().unwrap(), words.next().unwrap().parse().unwrap());
    let record = Agent {
        name: name.into(), kind: Kind::Claude, command: "claude".into(), cwd: home.to_string_lossy().into(), created_at: 1,
        status, status_since: 1, window_id: Some(window.into()), pane_id: Some(pane.into()), session_id: session.map(Into::into),
        last_message: Some("done".into()), waiting_for: None, approval: None, model: None, effort: None, label: None, prompted: None,
        // As the hook writes a finished turn.
        turn_done: status == Status::NeedsReply, rev: 0,
    };
    agent::save(&record).unwrap();
    (agent::load(name).unwrap().unwrap(), pid)
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the pid exists; it is one this test started.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Ends a fake agent this test started, with its children (the pane's process leads its group).
fn end_group(pid: i32) {
    // SAFETY: a process group this test started.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
}

fn seen_of(a: &Agent) -> app_session::Seen {
    app_session::Seen { name: a.name.clone(), session_id: a.session_id.clone().unwrap_or_default(), rev: a.rev }
}

/// Closes `a` as last read, with nothing more for the app to check.
fn close(a: &Agent) -> Result<(), String> {
    app_session::close_idle(&seen_of(a), &|_| Ok(()))
}

/// Runs `test` again in a child with its own home and tmux socket; true in the parent, which then has nothing left
/// to do. The child's tmux server, socket file and home are removed afterwards.
fn in_private_tmux(test: &str) -> bool {
    if std::env::var_os("BCA_MEMORY_TEST_CHILD").is_some() {
        return false;
    }
    let dir = std::env::temp_dir().join(format!("bca-memory-{}-{test}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let socket = format!("bca-memory-test-{}-{}", std::process::id(), test.len());
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("BCA_MEMORY_TEST_CHILD", "1")
        .env("BCA_HOME", &dir)
        .env("BCA_SOCKET", &socket)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .output()
        .unwrap();
    let _ = Command::new(bca::tmux::find_tmux_bin()).args(["-L", &socket, "kill-server"]).output();
    // SAFETY: getuid only reads this process's user id.
    let sockets = std::env::var_os("TMUX_TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into()).join(format!("tmux-{}", unsafe { libc::getuid() }));
    let _ = fs::remove_file(sockets.join(&socket));
    let _ = fs::remove_file(sockets.join(format!("{socket}.bca-start.lock")));
    fs::remove_dir_all(&dir).unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    true
}

/// A server like the app's, with one unrelated session already in it: a pane whose agent ended stays, dead, so it
/// can be resumed in place.
fn server(socket: &str) {
    tmux(socket, &["-f", "/dev/null", "new-session", "-d", "-s", "keep", "sleep 600"]);
    tmux(socket, &["set", "-g", "remain-on-exit", "on"]);
}

#[test]
fn conversations_are_measured_and_idle_ones_close_resumably() {
    if in_private_tmux("conversations_are_measured_and_idle_ones_close_resumably") {
        return;
    }
    let home = agent::bca_home();
    let socket = std::env::var("BCA_SOCKET").unwrap();
    server(&socket);
    let (waiting, waiting_pid) = conversation(&socket, &home, "claude-waiting", Status::NeedsReply, Some("saved-1"));
    let (exited, _) = conversation(&socket, &home, "claude-gone", Status::Exited, Some("saved-2"));
    tmux(&socket, &["kill-pane", "-t", exited.pane_id.as_deref().unwrap()]);
    let (working, working_pid) = conversation(&socket, &home, "claude-working", Status::Running, Some("saved-w"));
    let (approval, approval_pid) = conversation(&socket, &home, "claude-approval", Status::NeedsApproval, Some("saved-a"));
    let (unsaved, unsaved_pid) = conversation(&socket, &home, "claude-unsaved", Status::NeedsReply, None);
    let waiting_pane = waiting.pane_id.clone().unwrap();

    // 1. Measured from the pane's process: it and its two children, with their memory.
    let pane_pid: i32 = tmux(&socket, &["display-message", "-p", "-t", &waiting_pane, "#{pane_pid}"]).parse().unwrap();
    assert_eq!(pane_pid, waiting_pid);
    let procs = memory::Procs::snapshot();
    let u = procs.usage(waiting_pid);
    assert_eq!(u.processes, 3, "the sleeper and its two children: {u:?}");
    assert!(u.bytes > 1_000_000, "{u:?}");
    let children = procs.tree(waiting_pid);

    // 2. `bca status --json` carries it, keys as before plus `memory`; exited ones have none.
    let out = Command::new(env!("CARGO_BIN_EXE_bca")).args(["status", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = rows.as_array().unwrap().iter().find(|r| r["name"] == "claude-waiting").unwrap();
    assert!(row["memory"]["bytes"].as_u64().unwrap() > 1_000_000, "{row}");
    assert_eq!(row["memory"]["processes"], 3, "{row}");
    assert_eq!(row["status"], "needs_reply");
    let gone = rows.as_array().unwrap().iter().find(|r| r["name"] == "claude-gone").unwrap();
    assert!(gone["memory"].is_null(), "{gone}");
    let text = Command::new(env!("CARGO_BIN_EXE_bca")).arg("status").output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains(" MB  [claude-waiting]"), "{text}");

    // 3. Offered: only the one that finished a turn, waits on a reply and reopens by its id.
    let panes = Tmux::from_env().panes();
    let offered: Vec<String> = agent::list().0.iter().filter_map(|a| app_session::idle_offer(a, &panes)).map(|s| s.name).collect();
    assert_eq!(offered, ["claude-waiting"], "working, approval-waiting, exited and unsaved ones are never offered");
    assert_eq!(app_session::idle_offer(&waiting, &panes), Some(seen_of(&waiting)));

    // 4. Only an idle conversation that can be resumed by id is closed; the others are not even rewritten.
    for (other, pid) in [(&working, working_pid), (&approval, approval_pid), (&unsaved, unsaved_pid)] {
        assert!(close(other).is_err(), "closed {}", other.name);
        assert!(alive(pid), "killed {}", other.name);
        assert_eq!(&agent::load(&other.name).unwrap().unwrap(), other, "rewrote {}", other.name);
    }
    // Even marked finished, a busy record is refused.
    agent::save(&Agent { turn_done: true, ..working.clone() }).unwrap();
    let marked = agent::load(&working.name).unwrap().unwrap();
    assert!(close(&marked).unwrap_err().contains("only conversations waiting on a reply"));
    assert!(alive(working_pid));
    // A pane that is not positively its own is left alone, even when the record says it waits.
    let keep_pane = tmux(&socket, &["display-message", "-p", "-t", "=keep:", "#{pane_id}"]);
    agent::save(&Agent { name: "claude-impostor".into(), pane_id: Some(keep_pane), rev: 0, ..waiting.clone() }).unwrap();
    let impostor = agent::load("claude-impostor").unwrap().unwrap();
    assert!(close(&impostor).unwrap_err().contains("not confirmed"));
    agent::remove(&impostor.name).unwrap();

    close(&waiting).unwrap();
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", &waiting_pane, "#{pane_dead}"]), "1", "the pane stays, dead, to resume in");
    wait_for("the agent's children did not end", || children.iter().all(|p| !alive(*p)));
    let closed = agent::load(&waiting.name).unwrap().unwrap();
    assert_eq!((closed.status, closed.turn_done), (Status::Exited, false));
    assert_eq!(closed.session_id.as_deref(), Some("saved-1"), "kept for resuming the same conversation");
    assert_eq!(closed.launch_intent(false), agent::LaunchIntent::ResumeById("saved-1".into()), "it reopens exactly that one");
    assert_eq!(closed.pane_id, waiting.pane_id);
    assert_eq!(closed.last_message, waiting.last_message);
    assert_eq!(closed.effective_status(&Tmux::from_env().panes()), Status::Exited);
    assert!(!memory::Procs::snapshot().contains(waiting_pid));
    // The others run on.
    assert!(alive(working_pid) && alive(approval_pid) && alive(unsaved_pid));
    // Closing it again is refused: it is no longer waiting.
    assert!(close(&closed).is_err());
    for pid in [working_pid, approval_pid, unsaved_pid] {
        end_group(pid);
    }
}

/// Closing waits for an agent that does not end on SIGHUP. Whatever happens meanwhile must stop the escalation and
/// leave the record alone: a hook saving under the record lock (even in the same second, with the same status), the
/// pane getting another process, the app's own check (open Codex questions) turning up something, or the
/// conversation coming on screen.
#[test]
fn closing_stops_when_the_conversation_or_its_process_changes() {
    if in_private_tmux("closing_stops_when_the_conversation_or_its_process_changes") {
        return;
    }
    let home = agent::bca_home();
    let socket = std::env::var("BCA_SOCKET").unwrap();
    server(&socket);
    let in_background = |seen: app_session::Seen| std::thread::spawn(move || app_session::close_idle(&seen, &|_| Ok(())));

    // 1. It starts working during the grace period: not killed, and its newer status stays.
    let (busy, busy_pid) = conversation_with(&socket, &home, "claude-busy", Status::NeedsReply, Some("saved-b"), true);
    let closing = in_background(seen_of(&busy));
    std::thread::sleep(Duration::from_millis(1500));
    {
        let _lock = agent::lock().unwrap();
        let now = agent::load(&busy.name).unwrap().unwrap();
        agent::save(&Agent { status: Status::Running, status_since: now.status_since + 1, turn_done: false, ..now }).unwrap();
    }
    assert!(closing.join().unwrap().is_err(), "closed a conversation that started working");
    assert!(alive(busy_pid), "killed a conversation that started working");
    assert_eq!(agent::load(&busy.name).unwrap().unwrap().status, Status::Running, "its newer status was overwritten");
    end_group(busy_pid);

    // 2. The same, in the same second and with the same timestamp, and then its process ends by itself: the final
    //    save must not write Exited over the newer record.
    let (quick, quick_pid) = conversation_with(&socket, &home, "claude-quick", Status::NeedsReply, Some("saved-q"), true);
    let closing = in_background(seen_of(&quick));
    std::thread::sleep(Duration::from_millis(1500));
    let newer = {
        let _lock = agent::lock().unwrap();
        let now = agent::load(&quick.name).unwrap().unwrap();
        agent::save(&Agent { status: Status::Running, turn_done: false, ..now.clone() }).unwrap();
        end_group(quick_pid);
        agent::load(&quick.name).unwrap().unwrap()
    };
    assert_eq!(newer.status_since, quick.status_since, "same timestamp as the offer");
    let _ = closing.join().unwrap();
    assert_eq!(agent::load(&quick.name).unwrap().unwrap(), newer, "wrote over a newer record");

    // 3. Its pane gets another process during the grace period: that one is not signalled.
    let (moved, moved_pid) = conversation_with(&socket, &home, "claude-moved", Status::NeedsReply, Some("saved-m"), true);
    let pane = moved.pane_id.clone().unwrap();
    let closing = in_background(seen_of(&moved));
    std::thread::sleep(Duration::from_millis(1500));
    tmux(&socket, &["respawn-pane", "-k", "-t", &pane, "-e", "BCA_ID=claude-moved", "sleep 600"]);
    let replacement: i32 = tmux(&socket, &["display-message", "-p", "-t", &pane, "#{pane_pid}"]).parse().unwrap();
    assert_ne!(replacement, moved_pid);
    assert!(closing.join().unwrap().is_err());
    assert!(alive(replacement), "signalled the pane's new process");
    // The old process ignored respawn's SIGHUP; it is this test's own, so it is ended here.
    end_group(moved_pid);
    end_group(replacement);

    // 4. The app's check is asked again before the escalation: a question tool that appears meanwhile stops it.
    let (late, late_pid) = conversation_with(&socket, &home, "claude-late", Status::NeedsReply, Some("saved-l"), true);
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let closing = std::thread::spawn({
        let (seen, asked) = (seen_of(&late), asked.clone());
        move || {
            app_session::close_idle(&seen, &|_| {
                // The first look and the one before SIGHUP pass; the one before SIGKILL finds a question.
                if asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 { Ok(()) } else { Err("a question is open".into()) }
            })
        }
    });
    assert_eq!(closing.join().unwrap().unwrap_err(), "a question is open");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(alive(late_pid), "killed after the check said no");
    assert_eq!(agent::load(&late.name).unwrap().unwrap(), late);
    end_group(late_pid);

    // 5. The user opens it on screen while the close waits to escalate: it stops there.
    let (shown, shown_pid) = conversation_with(&socket, &home, "claude-shown", Status::NeedsReply, Some("saved-s"), true);
    let closing = in_background(seen_of(&shown));
    std::thread::sleep(Duration::from_millis(1500));
    app_session::set_on_screen(vec![shown.name.clone()]);
    assert!(closing.join().unwrap().unwrap_err().contains("on screen"));
    assert!(alive(shown_pid), "killed a conversation the user opened");
    // Already on screen: refused at once.
    assert!(close(&shown).is_err());
    app_session::set_on_screen(Vec::new());
    end_group(shown_pid);

    // 6. It comes on screen from another thread during the last check before SIGHUP (the transcript scan): the
    //    signal must not go out.
    let (raced, raced_pid) = conversation(&socket, &home, "claude-raced", Status::NeedsReply, Some("saved-x"));
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let outcome = app_session::close_idle(&seen_of(&raced), &|_| {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            let name = raced.name.clone();
            std::thread::spawn(move || app_session::set_on_screen(vec![name])).join().unwrap();
        }
        Ok(())
    });
    app_session::set_on_screen(Vec::new());
    assert!(outcome.is_err(), "signalled a conversation that came on screen during the last check");
    assert!(alive(raced_pid));
    assert_eq!(agent::load(&raced.name).unwrap().unwrap(), raced);
    end_group(raced_pid);

    // 7. A record with no finished turn on record (one from before the marker, or one asking a question) is not
    //    closed, and neither is one that changed since the user saw it.
    let (older, older_pid) = conversation(&socket, &home, "claude-older", Status::NeedsReply, Some("saved-o"));
    let mut text: serde_json::Value = serde_json::to_value(&older).unwrap();
    text.as_object_mut().unwrap().remove("turn_done");
    text.as_object_mut().unwrap().remove("rev");
    fs::write(home.join("agents/claude-older.json"), text.to_string()).unwrap();
    let older = agent::load(&older.name).unwrap().unwrap();
    assert!(!older.turn_done);
    assert!(close(&older).is_err(), "closed a record from before the marker");
    agent::save(&Agent { turn_done: true, ..older.clone() }).unwrap();
    let finished = agent::load(&older.name).unwrap().unwrap();
    let stale = app_session::Seen { rev: finished.rev - 1, ..seen_of(&finished) };
    assert!(app_session::close_idle(&stale, &|_| Ok(())).is_err());
    assert!(alive(older_pid));
    // As seen, it closes.
    close(&finished).unwrap();
    wait_for("the agent did not end", || !alive(older_pid));
    end_group(older_pid);
}

/// Suspend Task ends a conversation whatever it is doing, even mid-turn, on screen, or ignoring SIGHUP, and leaves it
/// to be resumed: its pane stays, dead, and its record stays with its session id, saved Exited. One without a saved
/// session ends too. A pane that is not positively its own is left alone, and one with nothing running is a no-op.
#[test]
fn suspending_ends_a_working_conversation_and_leaves_it_resumable() {
    if in_private_tmux("suspending_ends_a_working_conversation_and_leaves_it_resumable") {
        return;
    }
    let home = agent::bca_home();
    let socket = std::env::var("BCA_SOCKET").unwrap();
    server(&socket);
    let (working, working_pid) = conversation_with(&socket, &home, "claude-mid-turn", Status::Running, Some("saved-t"), true);
    let (fresh, fresh_pid) = conversation(&socket, &home, "claude-no-session", Status::NeedsReply, None);
    let children = memory::Procs::snapshot().tree(working_pid);
    app_session::set_on_screen(vec![working.name.clone()]);

    assert!(app_session::end_resumable(&working.name).unwrap());
    app_session::set_on_screen(Vec::new());
    wait_for("the agent and its children did not end", || !alive(working_pid) && children.iter().all(|p| !alive(*p)));
    let pane = working.pane_id.as_deref().unwrap();
    assert_eq!(tmux(&socket, &["display-message", "-p", "-t", pane, "#{pane_dead}"]), "1", "the pane stays, dead, to resume in");
    let ended = agent::load(&working.name).unwrap().unwrap();
    assert_eq!((ended.status, ended.turn_done), (Status::Exited, false));
    assert_eq!(ended.launch_intent(false), agent::LaunchIntent::ResumeById("saved-t".into()), "it reopens exactly that one");
    assert_eq!((ended.pane_id.as_deref(), &ended.last_message), (Some(pane), &working.last_message));
    assert_eq!(ended.effective_status(&Tmux::from_env().panes()), Status::Exited);
    assert!(alive(fresh_pid), "only the conversation asked for ends");

    // Nothing left to end: no change.
    assert!(!app_session::end_resumable(&working.name).unwrap());
    assert_eq!(agent::load(&working.name).unwrap().unwrap(), ended);

    // No saved session: it ends all the same, and is not one that reopens by id.
    assert!(!app_session::resumable_later(&fresh));
    assert!(app_session::end_resumable(&fresh.name).unwrap());
    wait_for("the agent without a session did not end", || !alive(fresh_pid));
    assert_eq!(agent::load(&fresh.name).unwrap().unwrap().status, Status::Exited);

    // A pane that is not positively its own is left alone.
    let keep_pane = tmux(&socket, &["display-message", "-p", "-t", "=keep:", "#{pane_id}"]);
    let keep_pid: i32 = tmux(&socket, &["display-message", "-p", "-t", &keep_pane, "#{pane_pid}"]).parse().unwrap();
    agent::save(&Agent { name: "claude-impostor".into(), pane_id: Some(keep_pane), rev: 0, ..working.clone() }).unwrap();
    assert!(app_session::end_resumable("claude-impostor").unwrap_err().contains("not confirmed"));
    assert!(alive(keep_pid));
    agent::remove("claude-impostor").unwrap();
}
