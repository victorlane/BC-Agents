#![cfg(unix)] // drives tmux and fake sh agents
//! Memory per conversation (#285), against a private tmux server: a pane whose process starts children, measured
//! the way `shifu status` and the app measure it.
use shifu::{agent::{self, Agent, Kind}, app_session, memory, status::Status};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn tmux(socket: &str, args: &[&str]) -> String {
    let out = Command::new(shifu::tmux::find_tmux_bin()).arg("-L").arg(socket).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A pane's process in the test below; does nothing in a normal run. Starts two children, as an agent starts MCP
/// servers, then sleeps. Runs as this test program because macOS does not show the environment (SHIFU_ID) of its
/// own binaries such as /bin/sleep.
#[test]
fn sleeper() {
    if std::env::var_os("SHIFU_TEST_SLEEPER").is_some() {
        let _kids: Vec<_> = (0..2).map(|_| Command::new("/bin/sleep").arg("600").spawn().unwrap()).collect();
        if let Some(ready) = std::env::var_os("SHIFU_TEST_SLEEPER_READY") {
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
    let ready = home.join(format!("ready-{name}"));
    let sleeper = format!("'{}' --exact sleeper --nocapture", std::env::current_exe().unwrap().display());
    let created = tmux(socket, &[
        "new-session", "-d", "-P", "-F", "#{window_id} #{pane_id} #{pane_pid}", "-s", &app_session::session_name(name),
        "-e", &format!("SHIFU_ID={name}"), "-e", "SHIFU_TEST_SLEEPER=1", "-e", &format!("SHIFU_TEST_SLEEPER_READY={}", ready.display()), &sleeper,
    ]);
    wait_for(&format!("the sleeper in {name} did not start"), || ready.exists());
    let mut words = created.split(' ');
    let (window, pane, pid) = (words.next().unwrap(), words.next().unwrap(), words.next().unwrap().parse().unwrap());
    let record = Agent {
        name: name.into(), kind: Kind::Claude, command: "claude".into(), cwd: home.to_string_lossy().into(), created_at: 1,
        status, status_since: 1, window_id: Some(window.into()), pane_id: Some(pane.into()), session_id: session.map(Into::into),
        last_message: Some("done".into()), waiting_for: None, approval: None, model: None, effort: None, label: None,
    };
    agent::save(&record).unwrap();
    (record, pid)
}

/// Runs `test` again in a child with its own home and tmux socket; true in the parent, which then has nothing left
/// to do. The child's tmux server, socket file and home are removed afterwards.
fn in_private_tmux(test: &str) -> bool {
    if std::env::var_os("SHIFU_MEMORY_TEST_CHILD").is_some() {
        return false;
    }
    let dir = std::env::temp_dir().join(format!("shifu-memory-{}-{test}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let socket = format!("shifu-memory-test-{}-{}", std::process::id(), test.len());
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("SHIFU_MEMORY_TEST_CHILD", "1")
        .env("SHIFU_HOME", &dir)
        .env("SHIFU_SOCKET", &socket)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .output()
        .unwrap();
    let _ = Command::new(shifu::tmux::find_tmux_bin()).args(["-L", &socket, "kill-server"]).output();
    // SAFETY: getuid only reads this process's user id.
    let sockets = std::env::var_os("TMUX_TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into()).join(format!("tmux-{}", unsafe { libc::getuid() }));
    let _ = fs::remove_file(sockets.join(&socket));
    let _ = fs::remove_file(sockets.join(format!("{socket}.shifu-start.lock")));
    fs::remove_dir_all(&dir).unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    true
}

/// A server like the app's, with one unrelated session already in it.
fn server(socket: &str) {
    tmux(socket, &["-f", "/dev/null", "new-session", "-d", "-s", "keep", "sleep 600"]);
    tmux(socket, &["set", "-g", "remain-on-exit", "on"]);
}

#[test]
fn conversations_are_measured_with_their_children() {
    if in_private_tmux("conversations_are_measured_with_their_children") {
        return;
    }
    let home = agent::shifu_home();
    let socket = std::env::var("SHIFU_SOCKET").unwrap();
    server(&socket);
    let (waiting, waiting_pid) = conversation(&socket, &home, "claude-waiting", Status::NeedsReply, Some("saved-1"));
    let (exited, _) = conversation(&socket, &home, "claude-gone", Status::Exited, Some("saved-2"));
    tmux(&socket, &["kill-pane", "-t", exited.pane_id.as_deref().unwrap()]);
    let waiting_pane = waiting.pane_id.clone().unwrap();

    // 1. Measured from the pane's process: it and its two children, with their memory.
    let pane_pid: i32 = tmux(&socket, &["display-message", "-p", "-t", &waiting_pane, "#{pane_pid}"]).parse().unwrap();
    assert_eq!(pane_pid, waiting_pid);
    let procs = memory::Procs::snapshot();
    let u = procs.usage(waiting_pid);
    assert_eq!(u.processes, 3, "the sleeper and its two children: {u:?}");
    assert!(u.bytes > 1_000_000, "{u:?}");

    // 2. `shifu status --json` carries it, keys as before plus `memory`; exited ones have none.
    let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(["status", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = rows.as_array().unwrap().iter().find(|r| r["name"] == "claude-waiting").unwrap();
    assert!(row["memory"]["bytes"].as_u64().unwrap() > 1_000_000, "{row}");
    assert_eq!(row["memory"]["processes"], 3, "{row}");
    assert_eq!(row["status"], "needs_reply");
    let gone = rows.as_array().unwrap().iter().find(|r| r["name"] == "claude-gone").unwrap();
    assert!(gone["memory"].is_null(), "{gone}");
    let text = Command::new(env!("CARGO_BIN_EXE_shifu")).arg("status").output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains(" MB  [claude-waiting]"), "{text}");
}
