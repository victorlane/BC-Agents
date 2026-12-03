#![cfg(unix)] // drives tmux and fake sh agents
//! `bca hook` runs as a subprocess: feed stdin, check the agent file and stdout.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bca-test-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("agents")).unwrap();
    dir
}

fn write_agent(home: &Path, name: &str, status: &str) {
    let json = format!(
        r#"{{"name":"{name}","kind":"claude","command":"claude","cwd":"/tmp","created_at":100,
        "status":"{status}","status_since":100,"window_id":"@1","pane_id":"%1","session_id":null,"last_message":null}}"#
    );
    fs::write(home.join("agents").join(format!("{name}.json")), json).unwrap();
}

fn read_agent(home: &Path, name: &str) -> serde_json::Value {
    let text = fs::read_to_string(home.join("agents").join(format!("{name}.json"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Returns (exit code, stdout, stderr). Runs without the TMUX environment, so no tmux is touched.
fn run_hook(home: &Path, bca_id: Option<&str>, event: &str, stdin: &str) -> (i32, Vec<u8>, Vec<u8>) {
    run_hook_env(home, bca_id, event, stdin, &[])
}

fn run_hook_env(home: &Path, bca_id: Option<&str>, event: &str, stdin: &str, envs: &[(&str, &Path)]) -> (i32, Vec<u8>, Vec<u8>) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bca"));
    cmd.args(["hook", "claude", event])
        .env("BCA_HOME", home)
        .env_remove("BCA_ID")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(id) = bca_id {
        cmd.env("BCA_ID", id);
    }
    let mut child = cmd.spawn().unwrap();
    // A hook that refuses at once (an unsafe BCA_ID) may exit before reading stdin; its exit code is what counts.
    if let Err(e) = child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
    }
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap(), out.stdout, out.stderr)
}

#[test]
fn permission_request_sets_needs_approval_silently() {
    let home = temp_home("perm");
    write_agent(&home, "claude-p", "running");
    let (code, stdout, stderr) = run_hook(&home, Some("claude-p"), "PermissionRequest", r#"{"tool_name":"Bash","session_id":"s-1"}"#);
    assert_eq!(code, 0);
    assert!(stdout.is_empty(), "stdout must be empty");
    assert!(stderr.is_empty(), "stderr must be empty");
    let a = read_agent(&home, "claude-p");
    assert_eq!(a["status"], "needs_approval");
    assert_eq!(a["session_id"], "s-1");
    assert!(a["status_since"].as_u64().unwrap() > 100);
}

#[test]
fn stop_records_last_message() {
    let home = temp_home("stop");
    write_agent(&home, "claude-p", "running");
    let (code, stdout, _) = run_hook(&home, Some("claude-p"), "Stop", r#"{"last_assistant_message":"README is fixed"}"#);
    assert_eq!(code, 0);
    assert!(stdout.is_empty());
    let a = read_agent(&home, "claude-p");
    assert_eq!(a["status"], "needs_reply");
    assert_eq!(a["last_message"], "README is fixed");
}

#[test]
fn full_event_sequence_through_processes() {
    let home = temp_home("seq");
    write_agent(&home, "claude-p", "starting");
    let steps = [
        ("SessionStart", "{}", "idle"),
        ("UserPromptSubmit", "{}", "running"),
        ("PreToolUse", r#"{"tool_name":"Bash"}"#, "running"),
        ("PermissionRequest", r#"{"tool_name":"Bash"}"#, "needs_approval"),
        ("PostToolUse", r#"{"tool_name":"Bash"}"#, "running"),
        ("Stop", "{}", "needs_reply"),
        // A sub-agent still finishing up does not wake it; its own tool starting does.
        ("PreToolUse", r#"{"tool_name":"Bash","agent_id":"a1"}"#, "needs_reply"),
        ("PreToolUse", r#"{"tool_name":"Bash"}"#, "running"),
        ("Stop", "{}", "needs_reply"),
        ("SessionEnd", "{}", "exited"),
        ("UserPromptSubmit", "{}", "running"),
        ("SessionEnd", "{}", "exited"),
        ("PostToolUse", r#"{"tool_name":"exec_command"}"#, "running"),
        ("Stop", "{}", "needs_reply"),
    ];
    for (event, stdin, want) in steps {
        let (code, stdout, _) = run_hook(&home, Some("claude-p"), event, stdin);
        assert_eq!(code, 0);
        assert!(stdout.is_empty());
        assert_eq!(read_agent(&home, "claude-p")["status"], want, "after {event}");
    }
}

#[test]
fn without_bca_id_nothing_changes() {
    let home = temp_home("noid");
    write_agent(&home, "claude-p", "running");
    let before = fs::read(home.join("agents/claude-p.json")).unwrap();
    let (code, stdout, stderr) = run_hook(&home, None, "Stop", "{}");
    assert_eq!(code, 0);
    assert!(stdout.is_empty());
    assert!(stderr.is_empty());
    assert_eq!(fs::read(home.join("agents/claude-p.json")).unwrap(), before);
}

#[test]
fn missing_agent_file_or_garbage_stdin_still_exits_zero() {
    let home = temp_home("missing");
    let (code, stdout, stderr) = run_hook(&home, Some("nobody"), "Stop", "not json at all");
    assert_eq!((code, stdout.is_empty(), stderr.is_empty()), (0, true, true));
    assert!(!home.join("agents/nobody.json").exists());

    write_agent(&home, "claude-p", "running");
    let (code, stdout, _) = run_hook(&home, Some("claude-p"), "Stop", "not json at all");
    assert_eq!(code, 0);
    assert!(stdout.is_empty());
    assert_eq!(read_agent(&home, "claude-p")["status"], "needs_reply");
}

#[test]
fn corrupt_agent_file_logs_and_exits_zero() {
    let home = temp_home("corrupt");
    fs::write(home.join("agents/claude-p.json"), "{ broken").unwrap();
    let (code, stdout, stderr) = run_hook(&home, Some("claude-p"), "Stop", "{}");
    assert_eq!(code, 0);
    assert!(stdout.is_empty());
    assert!(stderr.is_empty());
    let log = fs::read_to_string(home.join("hook-errors.log")).unwrap();
    assert!(log.contains("Stop"), "{log}");
}

#[test]
fn unsafe_bca_id_is_refused() {
    let home = temp_home("unsafe");
    let (code, stdout, _) = run_hook(&home, Some("../evil"), "Stop", "{}");
    assert_eq!(code, 0);
    assert!(stdout.is_empty());
    assert!(!home.join("evil.json").exists());
}

/// A fake tmux: logs its arguments one per line to `calls`; with a nonzero `exit_code` it writes to stderr and fails.
fn fake_tmux(home: &Path, exit_code: i32) -> (PathBuf, PathBuf) {
    let calls = home.join("tmux-calls.txt");
    let script = home.join("fake-tmux");
    fs::write(
        &script,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n[ {exit_code} -ne 0 ] && echo 'no server' >&2\nexit {exit_code}\n", calls.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, calls)
}

fn with_tmux<'a>(script: &'a Path, tmux_var: &'a Path, pane: &'a Path) -> [(&'static str, &'a Path); 3] {
    [("BCA_TMUX", script), ("TMUX", tmux_var), ("TMUX_PANE", pane)]
}

#[test]
fn status_change_sets_the_pane_option_through_the_servers_socket() {
    let home = temp_home("pane-opt");
    write_agent(&home, "claude-p", "running");
    let (script, calls) = fake_tmux(&home, 0);
    let envs = with_tmux(&script, Path::new("/tmp/fake-sock,123,0"), Path::new("%7"));
    let (code, stdout, stderr) = run_hook_env(&home, Some("claude-p"), "Stop", "{}", &envs);
    assert_eq!((code, stdout.is_empty(), stderr.is_empty()), (0, true, true));
    assert_eq!(fs::read_to_string(&calls).unwrap(), "-S /tmp/fake-sock set-option -p -t %7 @bca_status needs_reply\n");

    // No tmux call when the status did not change (a Stop after a Stop)
    let (code, _, _) = run_hook_env(&home, Some("claude-p"), "Stop", "{}", &envs);
    assert_eq!(code, 0);
    assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 1);
}

#[test]
fn no_tmux_call_without_tmux_or_pane_variables() {
    let home = temp_home("no-tmux-env");
    write_agent(&home, "claude-p", "running");
    let (script, calls) = fake_tmux(&home, 0);
    let (code, _, _) = run_hook_env(&home, Some("claude-p"), "Stop", "{}", &[("BCA_TMUX", script.as_path())]);
    assert_eq!(code, 0);
    let only_tmux = [("BCA_TMUX", script.as_path()), ("TMUX", Path::new("/tmp/s,1,0"))];
    write_agent(&home, "claude-p", "running");
    let (code, _, _) = run_hook_env(&home, Some("claude-p"), "Stop", "{}", &only_tmux);
    assert_eq!(code, 0);
    assert!(!calls.exists(), "without both TMUX and TMUX_PANE, tmux must not be called");
    assert_eq!(read_agent(&home, "claude-p")["status"], "needs_reply");
}

#[test]
fn failing_tmux_is_logged_and_hook_still_succeeds_silently() {
    let home = temp_home("tmux-fails");
    write_agent(&home, "claude-p", "running");
    let (script, _) = fake_tmux(&home, 1);
    let envs = with_tmux(&script, Path::new("/tmp/fake-sock,123,0"), Path::new("%7"));
    let (code, stdout, stderr) = run_hook_env(&home, Some("claude-p"), "Stop", "{}", &envs);
    assert_eq!((code, stdout.is_empty(), stderr.is_empty()), (0, true, true));
    assert_eq!(read_agent(&home, "claude-p")["status"], "needs_reply", "the status file is written all the same");
    let log = fs::read_to_string(home.join("hook-errors.log")).unwrap();
    assert!(log.contains("no server"), "{log}");
}

/// The app renames a conversation (or records its pane) while one of its hooks fires: each reads the record,
/// changes its own field and writes the whole file back. The hook has to wait for the writer already at work and
/// then apply its event on top of what that writer saved, or one of the two changes is lost.
#[test]
fn a_hook_waits_for_another_writer_of_the_record_and_keeps_its_change() {
    let home = temp_home("lock");
    write_agent(&home, "claude-p", "running");
    let record = home.join("agents").join("claude-p.json");

    // macOS checks a freshly built binary on its first run, which can take longer than the wait below.
    run_hook(&home, None, "Stop", "");

    // The other writer: takes the lock, has read the record, and has not written yet.
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.join("agents").join(".lock")).unwrap();
    lock.lock().unwrap();
    let mut renamed = read_agent(&home, "claude-p");
    renamed["label"] = "Edit the resume".into();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bca"));
    cmd.args(["hook", "claude", "Stop"]).env("BCA_HOME", &home).env("BCA_ID", "claude-p").env_remove("TMUX").env_remove("TMUX_PANE");
    let mut hook = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    hook.stdin.take().unwrap().write_all(r#"{"last_assistant_message":"README is fixed"}"#.as_bytes()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(read_agent(&home, "claude-p")["status"], "running", "the hook wrote while another writer held the record");

    fs::write(&record, serde_json::to_string(&renamed).unwrap()).unwrap();
    lock.unlock().unwrap();
    assert!(hook.wait().unwrap().success());
    let a = read_agent(&home, "claude-p");
    assert_eq!((a["label"].as_str(), a["status"].as_str(), a["last_message"].as_str()), (Some("Edit the resume"), Some("needs_reply"), Some("README is fixed")));
}
