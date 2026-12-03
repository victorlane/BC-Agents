use std::process::{Command, Stdio};
use std::io::Write;

/// The CLI with a home of its own: the shell running the tests may point BCA_HOME at a real one, whose recorded
/// language would change the help these tests read.
fn bca() -> Command {
    let home = std::env::temp_dir().join(format!("bca-web-cli-test-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bca"));
    command.env("BCA_HOME", home);
    command
}

#[test]
fn web_help_is_reachable_without_starting_any_browser() {
    let result = bca().args(["web", "help"]).output().unwrap();
    assert!(result.status.success());
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("headless web task pool"));
    assert!(text.contains("request --control"));
    let root = bca().arg("help").output().unwrap();
    let text = String::from_utf8(root.stdout).unwrap();
    assert!(text.contains("bca workspace help"));
    assert!(text.contains("bca computer help"));
    assert!(text.contains("bca browser help"));
    assert!(text.contains("bca web help"));
}

#[test]
fn malformed_request_does_not_connect_or_start_a_browser() {
    let mut child = bca().args(["web", "request"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"null\n").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["error"]["phase"], "not_dispatched");
}

#[test]
fn unavailable_runtime_returns_a_structured_not_dispatched_error() {
    let result = bca().args(["web", "request"])
        .env("BCA_WEB_RUNTIME", "/missing-bca-web-runtime/cli.mjs").output().unwrap();
    assert!(!result.status.success());
    let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reply["error"]["code"], "RUNTIME_UNAVAILABLE");
    assert_eq!(reply["error"]["phase"], "not_dispatched");
}
