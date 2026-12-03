#![cfg(unix)] // drives tmux and fake sh agents
//! Restore the real agent record through the shared lifecycle, with only tmux replaced.

use bca::{actions::{self, Action}, agent::{self, Agent, Kind}, app_session::{self, Config}, status::Status, tmux::Tmux};
use std::{fs, io::Write, os::unix::fs::PermissionsExt, path::Path, process::{Command, Stdio}};

const NAME: &str = "codex-restore";

fn hook(home: &Path, event: &str) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_bca"))
        .args(["hook", "codex", event])
        .env("BCA_HOME", home).env("BCA_ID", NAME)
        .env_remove("TMUX").env_remove("TMUX_PANE")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(br#"{"session_id":"saved-conversation","tool_name":"Bash","last_assistant_message":"Finished"}"#).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

fn fixture(scenario: &str) {
    let home = agent::bca_home();
    fs::create_dir_all(home.join("agents")).unwrap();
    let record = Agent {
        name: NAME.into(), kind: if scenario == "claude" { Kind::Claude } else { Kind::Codex },
        command: if scenario == "claude" { "claude" } else { "codex" }.into(),
        cwd: home.to_string_lossy().into(), created_at: 100,
        status: Status::Exited, status_since: 100,
        pane_id: Some("%old".into()), window_id: Some("@old".into()),
        session_id: if scenario == "fresh" { None } else { Some("saved-conversation".into()) },
        last_message: Some("Previous work finished".into()),
        waiting_for: None, approval: None,
        model: Some("test-model".into()), effort: Some("high".into()), label: Some("Keep my label".into()), prompted: None, turn_done: false, rev: 0,
    };
    agent::save(&record).unwrap();
    let record = agent::load(NAME).unwrap().unwrap();
    let config = Config {
        home: home.clone(), socket: "isolated-test".into(),
        bca_bin: env!("CARGO_BIN_EXE_bca").into(), user_statusline: None,
    };
    let outcome = app_session::resume_agent(&config, NAME);
    if scenario == "active" {
        assert!(outcome.unwrap_err().contains("still running"));
        assert_eq!(agent::load(NAME).unwrap().unwrap(), record);
        assert!(!home.join("launch.txt").exists());
        return;
    }
    if scenario.starts_with("fail-") {
        assert!(outcome.is_err());
        let failed = agent::load(NAME).unwrap().unwrap();
        assert_eq!(failed.effective_status(&Default::default()), Status::Exited);
        assert_eq!(failed.session_id, record.session_id);
        assert_eq!(failed.last_message, record.last_message);
        return;
    }
    outcome.unwrap();
    let restored = agent::load(NAME).unwrap().unwrap();
    let expected = match scenario {
        "prompt-new" | "prompt-dead" => Status::Running,
        "fresh" | "claude" => Status::Starting,
        _ => Status::Idle,
    };
    assert_eq!(restored.status, expected, "restore without SessionStart: {scenario}");
    assert!(restored.status_since > record.status_since);
    assert_eq!(restored.session_id, record.session_id);
    assert_eq!(restored.last_message, record.last_message);
    assert_eq!(restored.created_at, record.created_at);
    assert_eq!(restored.label, record.label);
    assert_eq!(restored.model, record.model);
    assert_eq!(restored.effort, record.effort);
    assert_eq!(restored.pane_id.as_deref(), Some(if scenario.ends_with("dead") { "%old" } else { "%new" }));
    let launch = fs::read_to_string(home.join("launch.txt")).unwrap();
    if scenario != "fresh" { assert!(launch.contains("saved-conversation")); }
    assert!(launch.contains("test-model"));

    if scenario == "claude" { return; }
    // A missed startup/prompt callback must not mask actual tool activity either.
    hook(&home, "PostToolUse");
    assert_eq!(agent::load(NAME).unwrap().unwrap().status, Status::Running);
    hook(&home, "Stop");
    let completed = agent::load(NAME).unwrap().unwrap();
    assert_eq!(completed.status, Status::NeedsReply);
    assert_eq!(completed.last_message.as_deref(), Some("Finished"));
    hook(&home, "SessionStart");
    assert_eq!(agent::load(NAME).unwrap().unwrap().status, Status::NeedsReply);
    hook(&home, "UserPromptSubmit");
    assert_eq!(agent::load(NAME).unwrap().unwrap().status, Status::Running);
    hook(&home, "SessionStart");
    assert_eq!(agent::load(NAME).unwrap().unwrap().status, Status::Running);
}

/// The tmux server is gone (a restart of the Mac): every record still names a pane of the old server.
fn lost_server_fixture(scenario: &str) {
    let home = agent::bca_home();
    fs::create_dir_all(home.join("agents")).unwrap();
    let record = |name: &str, kind: Kind, pane: &str, status: Status, since: u64, session: Option<&str>| Agent {
        name: name.into(), kind, command: kind.as_str().into(), cwd: home.to_string_lossy().into(), created_at: 100,
        status, status_since: since, pane_id: Some(pane.into()), window_id: Some("@old".into()),
        session_id: session.map(Into::into), last_message: Some("Previous work finished".into()), waiting_for: None, approval: None,
        model: None, effort: None, label: None, prompted: None, turn_done: false, rev: 0,
    };
    // Made by this version (`prompted` known) and never given a turn, or given one whose hook named no session.
    let untouched = |name: &str, kind: Kind, pane: &str| Agent { last_message: None, prompted: Some(false), ..record(name, kind, pane, Status::Starting, 100, None) };
    for agent in [
        record("claude-recent", Kind::Claude, "%1", Status::NeedsReply, 300, Some("claude-conversation")),
        record("codex-older", Kind::Codex, "%2", Status::Idle, 200, Some("codex-conversation")),
        record("codebuddy-unsaved", Kind::CodeBuddy, "%5", Status::Starting, 100, None),
        untouched("codex-untouched", Kind::Codex, "%3"),
        untouched("opencode-untouched", Kind::OpenCode, "%4"),
        untouched("codex-prompted", Kind::Codex, "%6"),
    ] { agent::save(&agent).unwrap(); }
    // opencode's startup hook names no session and makes it idle; Codex's prompt hook here names none either.
    hook_as(&home, "opencode-untouched", "opencode", "SessionStart", "{}");
    hook_as(&home, "codex-prompted", "codex", "UserPromptSubmit", "{}");
    let opened = agent::load("opencode-untouched").unwrap().unwrap();
    assert_eq!((opened.status, opened.prompted), (Status::Idle, Some(false)));
    assert_eq!(agent::load("codex-prompted").unwrap().unwrap().prompted, Some(true));
    let config = Config {
        home: home.clone(), socket: "isolated-test".into(),
        bca_bin: env!("CARGO_BIN_EXE_bca").into(), user_statusline: None,
    };
    let load = |name: &str| agent::load(name).unwrap().unwrap();
    let outcome = app_session::resume_agent(&config, "claude-recent");
    // The new server numbers its panes from %0 again: an old id may now be another agent's pane.
    let reused = std::collections::HashMap::from([
        ("%1".to_string(), agent::PaneInfo { dead: false, window_id: "@1".into(), index: 0 }),
        ("%2".to_string(), agent::PaneInfo { dead: false, window_id: "@2".into(), index: 0 }),
        ("%5".to_string(), agent::PaneInfo { dead: false, window_id: "@5".into(), index: 0 }),
    ]);
    for name in ["codex-older", "codebuddy-unsaved", "codex-untouched", "opencode-untouched", "codex-prompted"] {
        let lost = load(name);
        assert_eq!((lost.pane_id.as_deref(), lost.effective_status(&reused)), (None, Status::Exited), "{name}");
    }
    assert_eq!(load("codex-older").session_id.as_deref(), Some("codex-conversation"));
    if scenario == "server-gone-launch-fails" {
        assert!(outcome.is_err());
        let failed = load("claude-recent");
        assert_eq!((failed.pane_id.as_deref(), failed.effective_status(&reused)), (None, Status::Exited));
        assert_eq!(failed.session_id.as_deref(), Some("claude-conversation"));
        return;
    }
    outcome.unwrap();
    assert_eq!(load("claude-recent").pane_id.as_deref(), Some("%new"));
    assert!(fs::read_to_string(home.join("launch.txt")).unwrap().contains("claude-conversation"));
    app_session::resume_agent(&config, "codex-older").unwrap();
    assert_eq!((load("codex-older").pane_id.as_deref(), load("codex-older").status), (Some("%new"), Status::Idle));
    assert!(fs::read_to_string(home.join("launch.txt")).unwrap().contains("codex-conversation"));

    // Never given a turn: opened again, each starts as new instead of taking the folder's latest conversation.
    let launched = |name: &str| {
        app_session::resume_agent(&config, name).unwrap();
        fs::read_to_string(home.join("launch.txt")).unwrap()
    };
    let codex = launched("codex-untouched");
    assert!(!codex.contains("'resume'") && !codex.contains("--last"), "{codex}");
    let opencode = launched("opencode-untouched");
    assert!(!opencode.contains("--continue"), "{opencode}");
    assert_eq!(load("codex-untouched").prompted, Some(false));
    // Given a turn without an id: resumed, and still after that resume exits before any hook (a second retry).
    for attempt in 1..=2 {
        let codex = launched("codex-prompted");
        assert!(codex.contains("'resume'") && codex.contains("'--last'"), "attempt {attempt}: {codex}");
        assert_eq!((load("codex-prompted").status, load("codex-prompted").prompted), (Status::Starting, Some(true)));
    }
}

/// The real `bca hook <agent> <event>` as the agent `name` sends it, `input` on stdin.
fn hook_as(home: &Path, name: &str, agent: &str, event: &str, input: &str) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_bca"))
        .args(["hook", agent, event])
        .env("BCA_HOME", home).env("BCA_ID", name)
        .env_remove("TMUX").env_remove("TMUX_PANE")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Which conversation a relaunch opens, decided on the record as it is when the relaunch starts. `race-*`: a prompt
/// hook naming the conversation finishes while the relaunch asks tmux for its panes (the stub runs it there).
fn identity_fixture(scenario: &str) {
    let home = agent::bca_home();
    fs::create_dir_all(home.join("agents")).unwrap();
    let config = Config {
        home: home.clone(), socket: "isolated-test".into(),
        bca_bin: env!("CARGO_BIN_EXE_bca").into(), user_statusline: None,
    };
    let codex = |session: Option<&str>| Agent {
        name: NAME.into(), kind: Kind::Codex, command: "codex".into(), cwd: home.to_string_lossy().into(), created_at: 100,
        status: Status::Exited, status_since: 100, pane_id: Some("%old".into()), window_id: Some("@old".into()),
        session_id: session.map(Into::into), last_message: None, waiting_for: None, approval: None,
        model: None, effort: None, label: None, prompted: Some(false), turn_done: false, rev: 0,
    };
    let load = || agent::load(NAME).unwrap().unwrap();
    let launch = || fs::read_to_string(home.join("launch.txt")).unwrap_or_default();
    let workbench = || actions::run(&Tmux::from_env(), env!("CARGO_BIN_EXE_bca"), Action::Resume, NAME, "@old");
    match scenario {
        "race-new" | "race-fail-new" | "race-workbench-dead" => {
            agent::save(&codex(None)).unwrap();
            let outcome = if scenario == "race-workbench-dead" { workbench() } else { app_session::resume_agent(&config, NAME) };
            let after = load();
            // The hook's turn and conversation are kept, and they decided the launch.
            assert_eq!((after.prompted, after.session_id.as_deref()), (Some(true), Some("race-conversation")), "{scenario}");
            if scenario == "race-fail-new" {
                assert!(outcome.is_err());
                assert_eq!(after.effective_status(&Default::default()), Status::Exited);
                return;
            }
            outcome.unwrap();
            assert!(launch().contains("'resume'") && launch().contains("race-conversation"), "{scenario}: {}", launch());
        }
        "native-resume-new" => {
            // The user picked an earlier conversation in the agent's own resume menu, then quit before a prompt.
            agent::save(&Agent { kind: Kind::Claude, command: "claude".into(), status: Status::Starting, ..codex(None) }).unwrap();
            hook_as(&home, NAME, "claude", "SessionStart", r#"{"session_id":"picked-conversation","source":"resume"}"#);
            agent::save(&Agent { status: Status::Exited, ..load() }).unwrap();
            app_session::resume_agent(&config, NAME).unwrap();
            assert!(launch().contains("'--resume' 'picked-conversation'"), "{}", launch());
        }
        "fresh-forgets-new" => {
            // Started, named session A at startup, never prompted: opened again it starts fresh and forgets A.
            agent::save(&codex(Some("startup-a"))).unwrap();
            app_session::resume_agent(&config, NAME).unwrap();
            assert!(!launch().contains("'resume'"), "{}", launch());
            assert_eq!((load().session_id, load().prompted), (None, Some(false)));
            // The new process's prompt names no session: the next resume never reopens A.
            hook_as(&home, NAME, "codex", "UserPromptSubmit", "{}");
            agent::save(&Agent { status: Status::Exited, ..load() }).unwrap();
            app_session::resume_agent(&config, NAME).unwrap();
            assert!(launch().contains("'--last'") && !launch().contains("startup-a"), "{}", launch());
        }
        "pi-resume-new" | "pi-resume-workbench-dead" => {
            // In Pi the user picked an earlier session with /resume, then quit before a prompt; the extension sends
            // the reason as `source`. Reopened from the app or the workbench, it opens that session file.
            agent::save(&Agent { kind: Kind::Pi, command: "pi".into(), status: Status::Starting, ..codex(None) }).unwrap();
            hook_as(&home, NAME, "pi", "SessionStart", r#"{"session_id":"/sessions/picked.jsonl","source":"resume"}"#);
            assert_eq!(load().prompted, Some(true));
            agent::save(&Agent { status: Status::Exited, ..load() }).unwrap();
            if scenario.contains("workbench") { workbench().unwrap() } else { app_session::resume_agent(&config, NAME).unwrap() }
            assert!(launch().contains("'--session' '/sessions/picked.jsonl'"), "{scenario}: {}", launch());
            assert_eq!(load().session_id.as_deref(), Some("/sessions/picked.jsonl"));
        }
        "retry-resume-new" => {
            // A prompted conversation's resume ended at launch; Retry repeats that resume by its id.
            agent::save(&Agent { prompted: Some(true), ..codex(Some("kept-conversation")) }).unwrap();
            app_session::retry_agent(&config, NAME).unwrap();
            assert!(launch().contains("'resume'") && launch().contains("kept-conversation"), "{}", launch());
            assert_eq!((load().session_id.as_deref(), load().prompted), (Some("kept-conversation"), Some(true)));
        }
        "retry-old-new" => {
            // A record from before `prompted`, with no id and no reply, that ended at its launch: Retry starts fresh.
            agent::save(&Agent { prompted: None, ..codex(None) }).unwrap();
            app_session::retry_agent(&config, NAME).unwrap();
            assert!(!launch().contains("'resume'"), "{}", launch());
        }
        "retry-legacy-work-new" => {
            // From before `prompted`, no id, a reply on record: its resume (`--last`) ended at launch. Retry repeats
            // that resume, and the reply is kept as a turn on record, never as `prompted=false`.
            agent::save(&Agent { prompted: None, last_message: Some("Done.".into()), ..codex(None) }).unwrap();
            app_session::retry_agent(&config, NAME).unwrap();
            assert!(launch().contains("'resume'") && launch().contains("'--last'"), "{}", launch());
            assert_eq!(load().prompted, Some(true));
        }
        "idfail-fresh-new" | "idfail-retry-new" | "idfail-workbench-dead" => {
            // tmux never starts the replacement: the identity the relaunch would have replaced stays.
            let (session, prompted) = if scenario == "idfail-fresh-new" { ("startup-a", Some(false)) } else { ("kept-conversation", Some(true)) };
            agent::save(&Agent { prompted, ..codex(Some(session)) }).unwrap();
            let outcome = match scenario {
                "idfail-retry-new" => app_session::retry_agent(&config, NAME),
                "idfail-workbench-dead" => workbench(),
                _ => app_session::resume_agent(&config, NAME),
            };
            assert!(outcome.is_err(), "{scenario}");
            let after = load();
            assert_eq!((after.session_id.as_deref(), after.prompted), (Some(session), prompted), "{scenario}");
            assert_eq!(after.effective_status(&Default::default()), Status::Exited, "{scenario}");
        }
        "idfail-hook-new" => {
            // A hook wrote while the failing launch ran: its newer update is what stays.
            agent::save(&codex(Some("startup-a"))).unwrap();
            assert!(app_session::resume_agent(&config, NAME).is_err());
            assert_eq!((load().session_id.as_deref(), load().prompted), (Some("newer-conversation"), Some(true)));
        }
        s if s.starts_with("late-") => {
            // tmux rejects the first launch while a hook lands (the stub runs it there); the second launch works.
            // Reconciled field by field: a newer id stays, otherwise the replaced one comes back; a turn stays.
            let (session, prompted) = if s.starts_with("late-resume") { ("kept-conversation", Some(true)) } else { ("startup-a", Some(false)) };
            agent::save(&Agent { prompted, ..codex(Some(session)) }).unwrap();
            let relaunch = || if s.contains("workbench") { workbench() } else { app_session::resume_agent(&config, NAME) };
            assert!(relaunch().is_err(), "{s}");
            let after = load();
            let expected = match s {
                _ if s.starts_with("late-prompt") => (Some("startup-a"), Some(true)),
                _ if s.starts_with("late-end") => (Some("startup-a"), Some(false)),
                _ if s.starts_with("late-newid") => (Some("newer-conversation"), Some(true)),
                _ => (Some("kept-conversation"), Some(true)),
            };
            assert_eq!((after.session_id.as_deref(), after.prompted), expected, "{s}");
            assert_eq!(after.effective_status(&Default::default()), Status::Exited, "{s}");
            // The next relaunch opens what is on record: the kept id when a turn is on record, never the folder's latest.
            relaunch().unwrap();
            let next = launch();
            match expected {
                (Some(id), Some(true)) => assert!(next.contains("'resume'") && next.contains(id), "{s}: {next}"),
                _ => assert!(!next.contains("'resume'"), "{s}: {next}"),
            }
            assert!(!next.contains("--last"), "{s}: {next}");
        }
        _ => panic!("unknown scenario {scenario}"),
    }
}

#[test]
fn restored_sessions_and_activity_without_startup_callbacks() {
    // Re-exec with isolated environment instead of changing the test runner's environment.
    if let Ok(scenario) = std::env::var("BCA_TEST_RESTORE") {
        if scenario.starts_with("server-") { lost_server_fixture(&scenario) }
        else if ["race-", "native-", "fresh-forgets", "retry-", "idfail-", "pi-", "late-"].iter().any(|p| scenario.starts_with(p)) { identity_fixture(&scenario) }
        else { fixture(&scenario) }
        return;
    }
    let root = std::env::temp_dir().join(format!("bca-restore-status-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let tmux = root.join("tmux");
    fs::write(&tmux, r#"#!/bin/sh
for last do :; done
case " $* " in
  *" list-panes "*)
    case "$BCA_TEST_RESTORE" in race-*)
      printf '{"session_id":"race-conversation"}' | BCA_ID=codex-restore "$BCA_TEST_CLI" hook codex UserPromptSubmit ;;
    esac
    case "$BCA_TEST_RESTORE" in
      *dead) printf '%%old 1 @old 0\n';;
      active) printf '%%old 0 @old 0\n';;
    esac
    ;;
  *" new-session "*|*" respawn-pane "*)
    printf '%s' "$last" > "$BCA_HOME/launch.txt"
    case "$BCA_TEST_RESTORE" in
      prompt-*) printf '{"session_id":"saved-conversation"}' | "$BCA_TEST_CLI" hook codex UserPromptSubmit ;;
      late-*)
        if [ ! -e "$BCA_HOME/failed-once" ]; then
          : > "$BCA_HOME/failed-once"
          case "$BCA_TEST_RESTORE" in
            late-prompt-*|late-resume-*) printf '{}' | BCA_ID=codex-restore "$BCA_TEST_CLI" hook codex UserPromptSubmit ;;
            late-end-*) printf '{}' | BCA_ID=codex-restore "$BCA_TEST_CLI" hook codex SessionEnd ;;
            late-newid-*) printf '{"session_id":"newer-conversation"}' | BCA_ID=codex-restore "$BCA_TEST_CLI" hook codex UserPromptSubmit ;;
          esac
          exit 1
        fi ;;
      idfail-hook-*) printf '{"session_id":"newer-conversation"}' | BCA_ID=codex-restore "$BCA_TEST_CLI" hook codex UserPromptSubmit; exit 1 ;;
      fail-*|race-fail-*|idfail-*|server-gone-launch-fails) exit 1 ;;
    esac
    case " $* " in *" new-session "*) printf '%%new @new\n';; esac
    ;;
esac
"#).unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    for scenario in ["new", "dead", "prompt-new", "prompt-dead", "fresh", "claude", "fail-new", "fail-dead", "active", "server-gone", "server-gone-launch-fails",
        "race-new", "race-fail-new", "race-workbench-dead", "native-resume-new", "fresh-forgets-new",
        "retry-resume-new", "retry-old-new", "retry-legacy-work-new", "idfail-fresh-new", "idfail-retry-new", "idfail-workbench-dead",
        "idfail-hook-new", "pi-resume-new", "pi-resume-workbench-dead",
        "late-prompt-new", "late-prompt-workbench-dead", "late-end-new", "late-end-workbench-dead",
        "late-newid-new", "late-newid-workbench-dead", "late-resume-new", "late-resume-workbench-dead"] {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "restored_sessions_and_activity_without_startup_callbacks", "--nocapture"])
            .env("BCA_TEST_RESTORE", scenario).env("BCA_TEST_CLI", env!("CARGO_BIN_EXE_bca"))
            .env("BCA_HOME", root.join(scenario)).env("BCA_SOCKET", "isolated-test")
            .env("BCA_TMUX", &tmux).env("BCA_ID", NAME)
            .env_remove("TMUX").env_remove("TMUX_PANE")
            .output().unwrap();
        assert!(out.status.success(), "{scenario}: {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    fs::remove_dir_all(root).unwrap();
}
