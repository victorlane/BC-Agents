#![cfg(unix)] // asserts POSIX-quoted launch lines; Windows builds PowerShell ones
use bca::agent::{Agent, Kind};
use bca::hook::{apply_event, parse_input};
use bca::launch::{Permissions, agent_command, model_flags, resume_command};
use bca::status::Status;

#[test]
fn antigravity_launch_and_resume_keep_the_exact_conversation_and_model() {
    let kind = Kind::of_command("antigravity");
    assert_eq!(serde_json::to_value(kind).unwrap(), "antigravity");
    assert_eq!(kind, Kind::of_command("agy"));
    let pick = model_flags(kind, Some("gemini-3.8-flash-low"), Some("low"));
    let launch = agent_command(kind, "antigravity", "/opt/bca", "", &pick, Permissions::Bypass);
    assert_eq!(launch, "BCA_ANTIGRAVITY_BYPASS='1' 'agy' '--model' 'gemini-3.8-flash-low' '--effort' 'low'");
    let resumed = resume_command(kind, "antigravity", "/opt/bca", "", Some("conversation-a"), &pick, Permissions::Bypass, None);
    assert!(resumed.contains("'--conversation' 'conversation-a'"));
    assert!(resumed.contains("'--model' 'gemini-3.8-flash-low'"));
    // A never-started conversation has no ID. Do not resume some other task's latest conversation.
    let fresh = resume_command(kind, "agy", "/opt/bca", "", None, &pick, Permissions::Bypass, None);
    assert_eq!(fresh, launch);
}

#[test]
fn antigravity_hooks_capture_conversation_and_follow_the_execution_loop() {
    let kind = Kind::of_command("agy");
    let mut agent = Agent { name: "agy-test".into(), kind, command: "agy".into(), cwd: "/tmp".into(),
        created_at: 0, status: Status::Starting, status_since: 0, window_id: None, pane_id: None,
        session_id: None, last_message: None, waiting_for: None, approval: None, model: None, effort: None, label: None, prompted: None, turn_done: false, rev: 0 };
    let input = parse_input(r#"{"conversationId":"conversation-a","toolCall":{"name":"ask_question"}}"#);
    assert_eq!(input.session_id.as_deref(), Some("conversation-a"));
    assert_eq!(input.tool_name.as_deref(), Some("ask_question"));
    agent = apply_event(&agent, "SessionStart", &input, 1);
    agent = apply_event(&agent, "PreInvocation", &input, 2);
    assert_eq!(agent.status, Status::Running);
    agent = apply_event(&agent, "PreToolUse", &input, 3);
    assert_eq!(agent.status, Status::NeedsReply);
    agent = apply_event(&agent, "PostToolUse", &input, 4);
    assert_eq!(agent.status, Status::Running);
    agent = apply_event(&agent, "PostInvocation", &input, 5);
    assert_eq!(agent.status, Status::Running);
    agent = apply_event(&agent, "Stop", &input, 6);
    assert_eq!(agent.status, Status::NeedsReply);
    assert_eq!(agent.session_id.as_deref(), Some("conversation-a"));
}

#[test]
fn antigravity_neutral_hooks_update_only_their_own_bca_agent() {
    use std::{fs, io::Write, process::{Command, Stdio}};
    let root = std::env::temp_dir().join(format!("bca-agy-hook-{}", std::process::id()));
    fs::create_dir_all(root.join("agents")).unwrap();
    let path = root.join("agents/agy-test.json");
    let config = bca::launch::antigravity_config("{}", env!("CARGO_BIN_EXE_bca")).unwrap().unwrap();
    let config: serde_json::Value = serde_json::from_str(&config).unwrap();
    let command = config["bca-status"]["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap();
    let run_as = |id: Option<&str>, bypass: bool| {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command]).env("BCA_HOME", &root).env_remove("TMUX").env_remove("TMUX_PANE");
        if bypass { cmd.env(bca::launch::ANTIGRAVITY_BYPASS_ENV, "1"); } else { cmd.env_remove(bca::launch::ANTIGRAVITY_BYPASS_ENV); }
        if let Some(id) = id { cmd.env("BCA_ID", id); } else { cmd.env_remove("BCA_ID"); }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(br#"{"conversationId":"conversation-a","toolCall":{"name":"ask_question"}}"#).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        // The hooks file is global: only an Antigravity BC Agents started in no-confirmation mode is told `allow`.
        let expected = if id.is_some() && bypass { serde_json::json!({"decision":"allow"}) } else { serde_json::json!({}) };
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(), expected);
    };
    let run = |id: Option<&str>| run_as(id, false);
    run_as(None, true);
    let record = serde_json::json!({"name":"agy-test","kind":"antigravity","command":"agy","cwd":"/tmp","created_at":0,
        "status":"running","status_since":0,"window_id":null,"pane_id":null,"session_id":null,"last_message":null});
    fs::write(&path, record.to_string()).unwrap();
    run(None);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap(), record);
    run(Some("agy-test"));
    fs::write(&path, record.to_string()).unwrap();
    run_as(Some("agy-test"), true);
    let updated: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(updated["status"], "needs_reply");
    assert_eq!(updated["session_id"], "conversation-a");
    let mut parent = record;
    parent["kind"] = serde_json::json!("claude");
    fs::write(&path, parent.to_string()).unwrap();
    run(Some("agy-test"));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap(), parent);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn antigravity_background_work_is_not_reported_as_finished() {
    let kind = Kind::of_command("agy");
    let agent = Agent { name: "agy-test".into(), kind, command: "agy".into(), cwd: "/tmp".into(),
        created_at: 0, status: Status::Running, status_since: 0, window_id: None, pane_id: None,
        session_id: None, last_message: None, waiting_for: None, approval: None, model: None, effort: None, label: None, prompted: None, turn_done: false, rev: 0 };
    let input = parse_input(r#"{"conversationId":"conversation-a","fullyIdle":false}"#);
    assert_eq!(apply_event(&agent, "Stop", &input, 1).status, Status::Running);
}

#[test]
fn antigravity_waiting_for_its_first_prompt_is_idle_and_a_dead_pane_is_exited() {
    use bca::agent::{PaneInfo, initial_tab_status};
    use std::collections::HashMap;
    let kind = Kind::of_command("agy");
    let agent = Agent { name: "agy-test".into(), kind, command: "agy".into(), cwd: "/tmp".into(),
        created_at: 0, status: Status::Starting, status_since: 0, window_id: None, pane_id: Some("%1".into()),
        session_id: None, last_message: None, waiting_for: None, approval: None, model: None, effort: None, label: None, prompted: None, turn_done: false, rev: 0 };
    let panes = HashMap::from([("%1".into(), PaneInfo { dead: false, window_id: "@1".into(), index: 0 })]);
    assert_eq!(agent.effective_status(&panes), Status::Idle);
    assert_eq!(initial_tab_status(kind), Status::Idle);
    assert_eq!(agent.effective_status(&HashMap::new()), Status::Exited);
}
