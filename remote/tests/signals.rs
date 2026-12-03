//! `serve` and `relay` stop cleanly on SIGTERM (how launchd and Docker stop them), not only on Ctrl-C.
//! Each run uses its own temporary home and a free local port; nothing touches ~/.bca.
//! Windows has no SIGTERM: there the same tests send Ctrl-Break to the child's own process group, which is what a
//! console (or a service manager) sends and what `stop_signal` listens for.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn temporary_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("bca-remote-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("web")).unwrap();
    std::fs::write(home.join("web/index.html"), "<!doctype html>").unwrap();
    home
}

fn start(home: &Path, args: &[&str]) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bca-remote"));
    // Its own process group, so Ctrl-Break reaches it and not this test.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0000_0200);
    command
        .args(args)
        .env("BCA_REMOTE_HOME", home.join("remote"))
        .env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn terminate(child: &mut Child) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        let status = Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap();
        assert!(status.success());
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
        // SAFETY: sends Ctrl-Break to the child's own process group (its id), made for it in `start`.
        unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) }.expect("Ctrl-Break needs a console shared with the child");
    }
    let mut exited = None;
    wait_for("the process to exit", || {
        exited = child.try_wait().unwrap();
        exited.is_some()
    });
    exited.unwrap()
}

#[test]
fn serve_stops_cleanly_on_sigterm() {
    let home = temporary_home("serve");
    let web = home.join("web");
    let mut child = start(&home, &["serve", "--port", "0", "--web-root", web.to_str().unwrap()]);
    let service = home.join("remote/service.json");
    wait_for("service.json", || service.exists());
    let status = terminate(&mut child);
    assert!(status.success(), "serve did not shut down cleanly: {status:?}");
    assert!(!service.exists(), "serve left service.json behind");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn relay_stops_cleanly_on_sigterm() {
    let home = temporary_home("relay");
    let web = home.join("web");
    let key = home.join("relay-key");
    let mut child = start(&home, &["relay", "--port", "0", "--key-file", key.to_str().unwrap(), "--web-root", web.to_str().unwrap()]);
    let service = home.join("remote/relay-service.json");
    wait_for("relay-service.json", || service.exists());
    let status = terminate(&mut child);
    assert!(status.success(), "relay did not shut down cleanly: {status:?}");
    let _ = std::fs::remove_dir_all(&home);
}
