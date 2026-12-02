#![cfg(windows)]
//! The desktop app on psmux, end to end: two conversations, each opened the way the app opens its terminal, and a
//! message typed into one of them. psmux runs a server per session, so both sessions have a pane `%1` and a window
//! `@1`; before ids were session-qualified (`tmux::ids`) the app attached to the wrong session or answered "can't
//! find session". Skips when no tmux (psmux) is installed. Runs against an isolated `bca-app-…` server and home.
use bca::{agent, app_session, tmux::Tmux};
use std::time::{Duration, Instant};

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn two_app_conversations_open_and_take_input_on_psmux() {
    let tmux_bin = bca::tmux::find_tmux_bin();
    if std::process::Command::new(&tmux_bin).arg("-V").output().is_err() {
        eprintln!("no tmux/psmux installed; skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("bca-psmux-{}", std::process::id()));
    let project = dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let socket = format!("bca-app-wtest-{}", std::process::id());
    // SAFETY: this test binary runs this one test; nothing else reads the environment concurrently.
    unsafe {
        std::env::set_var("BCA_HOME", dir.join("home"));
        std::env::set_var("BCA_SOCKET", &socket);
    }
    let cfg = app_session::cli_config();
    let tmux = Tmux::from_env();
    let cwd = project.to_string_lossy().into_owned();

    let result = std::panic::catch_unwind(|| {
        let first = app_session::create_agent(&cfg, "terminal", &cwd, None, None).unwrap();
        let second = app_session::create_agent(&cfg, "terminal", &cwd, None, None).unwrap();
        assert_ne!(first, second);
        let a = agent::load(&first).unwrap().unwrap();
        let b = agent::load(&second).unwrap().unwrap();
        let (pa, pb) = (a.pane_id.clone().unwrap(), b.pane_id.clone().unwrap());
        // Session-qualified and therefore distinct, though psmux numbers both `%1`.
        assert!(pa.starts_with('=') && pb.starts_with('='), "{pa} {pb}");
        assert_ne!(pa, pb);

        // What `term_attach` does: each conversation resolves to its own session and pane.
        let (sa, pane_a) = app_session::attachment_target(&tmux, &a).unwrap();
        let (sb, pane_b) = app_session::attachment_target(&tmux, &b).unwrap();
        assert_eq!((pane_a.as_str(), pane_b.as_str()), (pa.as_str(), pb.as_str()));
        assert_ne!(sa, sb);
        assert!(tmux.run(["has-session", "-t", &sa]).is_ok(), "attach target {sa} must resolve");

        // A message to the second conversation lands there and only there.
        wait_for("the shell prompt", || tmux.run(["capture-pane", "-p", "-t", &pb]).is_ok_and(|s| s.contains("PS ")));
        bca::bridge::send(&tmux, &pb, "echo bca-psmux-marker").unwrap();
        wait_for("the marker", || tmux.run(["capture-pane", "-p", "-t", &pb]).is_ok_and(|s| s.matches("bca-psmux-marker").count() >= 2));
        assert!(!tmux.run(["capture-pane", "-p", "-t", &pa]).unwrap().contains("bca-psmux-marker"));

        // Status marks go to each conversation's own window.
        tmux.run(["set-option", bca::tmux::USER_PANE_SCOPE, "-t", &pa, "@bca_status", "waiting"]).unwrap();
        assert_eq!(tmux.run(["display-message", "-p", "-t", &pa, "#{@bca_status}"]).unwrap(), "waiting");
        assert_ne!(tmux.run(["display-message", "-p", "-t", &pb, "#{@bca_status}"]).unwrap(), "waiting");
    });
    let _ = tmux.run(["kill-server"]);
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}
