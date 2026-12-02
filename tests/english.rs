#![cfg(unix)] // drives tmux and fake sh agents
//! On an English Mac the app records `system-language` beside settings.json, and what the CLI says to agents and
//! people is English: the note new conversations get, `status`, `tell`. Real subprocesses; tmux is a stub.
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3000}'..='\u{303f}').contains(&c) || ('\u{ff00}'..='\u{ffef}').contains(&c))
}

#[test]
fn an_english_mac_gets_english_from_the_cli_and_the_session_note() {
    let home = std::env::temp_dir().join(format!("shifu-english-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join("agents")).unwrap();
    fs::write(home.join("settings.json"), r#"{"agent_permissions":"bypass"}"#).unwrap();
    shifu::lang::save_system_language(&home, "en-US").unwrap();
    for (name, status) in [("claude-a", "needs_reply"), ("codex-b", "idle")] {
        fs::write(home.join(format!("agents/{name}.json")), json!({
            "name":name, "kind":name.split('-').next().unwrap(), "command":"x", "cwd":"/tmp", "created_at":100,
            "status":status, "status_since":100, "window_id":"@1", "pane_id": if name == "claude-a" { "%1" } else { "%2" },
            "session_id":null, "last_message":"done"
        }).to_string()).unwrap();
    }
    fs::write(home.join("tasks.json"), r#"{"tasks":[{"id":"t-1","name":"Demo","project":"/tmp","agents":["claude-a"]}]}"#).unwrap();
    let tmux = home.join("tmux");
    fs::write(&tmux, "#!/bin/sh\ncase \" $* \" in\n  *\" list-panes \"*) printf '%%1 0 @1 0\\tA\\n%%2 0 @2 0\\tB\\n' ;;\n  *\" set-buffer \"*|*\" paste-buffer \"*|*\" send-keys \"*) printf '%s\\n' \"$*\" >> \"$SHIFU_HOME/sent.txt\" ;;\nesac\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(args).env("SHIFU_HOME", &home).env("SHIFU_SOCKET", "isolated-test")
            .env("SHIFU_TMUX", &tmux).env_remove("TMUX").env_remove("TMUX_PANE").output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };

    let status = cli(&["status"]);
    assert!(status.contains("Needs reply (1)") && status.contains("Idle (1)") && status.contains("task \"Demo\""), "{status}");
    assert!(status.contains("Last said: done") && !has_cjk(&status), "{status}");

    let told = cli(&["tell", "codex-b", "--from", "claude-a", "please review"]);
    assert!(told.starts_with("Sent to") && !has_cjk(&told), "{told}");
    let sent = fs::read_to_string(home.join("sent.txt")).unwrap();
    assert!(sent.contains("(from claude-a) please review"), "{sent}");

    // A long message is queued as a one-line pointer to its file: English, and short enough to type. Queuing needs
    // the conversation's native session.
    let record_path = home.join("agents/codex-b.json");
    let mut codex: Value = serde_json::from_str(&fs::read_to_string(&record_path).unwrap()).unwrap();
    codex["session_id"] = json!("s-b");
    fs::write(&record_path, codex.to_string()).unwrap();
    let long = format!("Please review the 0.4.12 notes and every link in them. {}", "More detail. ".repeat(60));
    cli(&["tell", "codex-b", "--queue", "--id", "long-1", &long]);
    let queued = fs::read_dir(home.join("inbox/codex-b")).unwrap().filter_map(|e| e.ok())
        .map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "json") && p.to_string_lossy().contains("long-1"))
        .expect("the queued message");
    let record: Value = serde_json::from_str(&fs::read_to_string(&queued).unwrap()).unwrap();
    let pointer = record["text"].as_str().unwrap();
    assert!(pointer.starts_with("Please review") && pointer.ends_with("; read it first)"), "{pointer}");
    assert!(pointer.chars().count() < 200 && !has_cjk(pointer), "{} characters: {pointer}", pointer.chars().count());
    // The longest id there is (80 characters) still gives a pointer that fits: its file gets a short name.
    let long_id = format!("tell-{}", "7".repeat(75));
    cli(&["tell", "codex-b", "--queue", "--id", &long_id, &long]);
    let saved = fs::read_dir(home.join("inbox/codex-b")).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "json") && p.to_string_lossy().contains(&long_id))
        .expect("the queued message with the long id");
    let record: Value = serde_json::from_str(&fs::read_to_string(&saved).unwrap()).unwrap();
    let pointer = record["text"].as_str().unwrap();
    assert!(pointer.chars().count() < 200, "{} characters: {pointer}", pointer.chars().count());

    let mut hook = Command::new(env!("CARGO_BIN_EXE_shifu"));
    hook.args(["hook", "claude", "SessionStart"]).env("SHIFU_HOME", &home).env("SHIFU_ID", "claude-a")
        .env_remove("TMUX").env_remove("TMUX_PANE")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = hook.spawn().unwrap();
    child.stdin.take().unwrap().write_all(br#"{"session_id":"s-1"}"#).unwrap();
    let out = child.wait_with_output().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).expect("SessionStart context");
    let context = value["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(context.contains("Below, shifu means") && context.contains("shifu reply <id>"), "{context}");
    assert!(context.contains("you belong to the task \"Demo\""), "{context}");
    // Kept short: agents read it at every start. With the task note about 1,900 characters, roughly the tokens of
    // the Chinese note (English runs about four characters a token).
    assert!(context.chars().count() < 2200, "{} characters", context.chars().count());
    // Only the task file's own headings stay Chinese: the app reads them from the file.
    let without_headings = ["# 终点", "# 重点", "# 清单", "# 记录"].iter().fold(context.to_string(), |c, h| c.replace(h, ""));
    assert!(!has_cjk(&without_headings), "{context}");
    fs::remove_dir_all(&home).unwrap();
}

/// #244: with SHIFU_HOME unset the CLI starts in the terminal edition's home (`~/.shifu`), which records no language,
/// and decides the language before switching to the app's home. It now follows what the app recorded.
#[test]
fn an_unset_shifu_home_still_follows_the_mac_s_language() {
    let home = std::env::temp_dir().join(format!("shifu-english-unset-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join(".shifu/app")).unwrap();
    shifu::lang::save_system_language(&home.join(".shifu/app"), "en-US").unwrap();
    for args in [&["tell", "--help"][..], &["status", "--bogus"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(args).env("HOME", &home).env_remove("SHIFU_HOME")
            .env_remove("SHIFU_SOCKET").env_remove("TMUX").env_remove("TMUX_PANE").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!has_cjk(&text), "{args:?}: {text}");
    }
    fs::remove_dir_all(&home).unwrap();
}

/// #244, as reviewed: app-bound commands choose the app's home before any text is translated, so the app's own
/// language choice beats the Mac's recorded language, and Computer Use reads that same home (its foreground policy
/// lives in its settings.json; its language shows which home it chose).
#[test]
fn app_commands_follow_the_app_s_own_choice_with_shifu_home_unset() {
    let home = std::env::temp_dir().join(format!("shifu-english-choice-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let app = home.join(".shifu/app");
    fs::create_dir_all(&app).unwrap();
    shifu::lang::save_system_language(&app, "en-US").unwrap();
    fs::write(app.join("settings.json"), r#"{"language":"zh"}"#).unwrap();
    for args in [&["status", "--bogus"][..], &["tell", "--help"][..], &["computer", "help"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(args).env("HOME", &home).env_remove("SHIFU_HOME")
            .env_remove("SHIFU_SOCKET").env_remove("TMUX").env_remove("TMUX_PANE").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(has_cjk(&text), "{args:?} ignored the app's choice of Chinese: {text}");
    }
    fs::remove_dir_all(&home).unwrap();
}

/// A CLI-only install (no desktop app, SHIFU_HOME unset) keeps the terminal edition's own settings for Computer Use,
/// as docs/COMPUTER-USE.md says: its `~/.shifu/settings.json` choice of language shows that home was used.
#[test]
fn a_cli_only_install_keeps_its_own_computer_settings() {
    let home = std::env::temp_dir().join(format!("shifu-english-cli-only-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join(".shifu")).unwrap();
    fs::write(home.join(".shifu/settings.json"), r#"{"language":"en"}"#).unwrap();
    let help = || {
        let out = Command::new(env!("CARGO_BIN_EXE_shifu")).args(["computer", "help"]).env("HOME", &home)
            .env_remove("SHIFU_HOME").env_remove("SHIFU_SOCKET").output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let text = help();
    assert!(!home.join(".shifu/app").exists(), "computer created an app home on a CLI-only install");
    assert!(text.contains("shifu computer") && !has_cjk(&text), "{text}");
    // A partial app home the CLI itself can leave behind (an empty folder, `shifu ask`'s asks/) is not the desktop.
    fs::create_dir_all(home.join(".shifu/app/asks")).unwrap();
    let text = help();
    assert!(!has_cjk(&text), "a partial app home displaced the terminal settings: {text}");
    // Once the desktop app has set up its home, its settings count.
    fs::write(home.join(".shifu/app/settings.json"), r#"{"language":"zh"}"#).unwrap();
    assert!(has_cjk(&help()), "the desktop app's settings were not used");
    fs::remove_dir_all(&home).unwrap();
}
