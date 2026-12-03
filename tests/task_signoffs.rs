#![cfg(unix)] // drives an isolated tmux server
//! Sign from a process launched inside a real, isolated tmux pane. A child's environment is not proof of authorship:
//! only the pane's own process tree, on the server the home recorded, counts. No test here ever reaches the system's
//! device-owner dialog: every master sign-off attempted is refused before it.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_bca");

fn fresh(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bca-sign-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("agents")).unwrap();
    dir
}

/// `bca` with `home`, on a tmux server that does not exist.
fn bca(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .env("BCA_HOME", home)
        .env("BCA_SOCKET", "bca-sign-test-unrelated")
        .env("BCA_TMUX", "/does/not/exist")
        .env("TMUX_TMPDIR", home)
        .env_remove("BCA_ID")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .output()
        .unwrap()
}

/// Runs inside the pane `only_the_verified_pane_can_sign_its_task_and_display_the_result` starts; a no-op otherwise.
#[test]
fn sign_from_pane() {
    let Some(dir) = std::env::var_os("BCA_TEST_SIGN_WORKER") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !dir.join("go").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Whatever the signing shell says about its server and its name, the pane decides.
    let run = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("BCA_HOME", &dir)
            .env("BCA_TMUX", "/does/not/exist")
            .env("BCA_SOCKET", "unrelated")
            .env("TMUX_TMPDIR", &dir)
            .env("BCA_ID", "wrong")
            .output()
            .unwrap()
    };
    let master = run(&["sign", "--master", "--task", "t-mine", "checked"]);
    let invalid = run(&["sign", "--task", "t-other", "checked"]);
    let valid = run(&["sign", "--task", "t-mine", "--commit", "12abcde", "Checked", "the", "game"]);
    fs::write(
        dir.join("result"),
        format!(
            "{} {} {} {}",
            master.status.success(),
            invalid.status.success(),
            valid.status.success(),
            String::from_utf8_lossy(&master.stderr).trim().to_owned() + " | " + String::from_utf8_lossy(&valid.stderr).trim()
        ),
    )
    .unwrap();
}

#[test]
fn only_the_verified_pane_can_sign_its_task_and_display_the_result() {
    let root = fresh("live");
    let tmux = ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .or_else(|| bca::clis::find_program(&std::env::var("PATH").unwrap_or_default(), &["tmux"]))
        .expect("tmux");
    let socket = root.join("server");
    let out = Command::new(&tmux)
        .arg("-S")
        .arg(&socket)
        .args(["-f", "/dev/null", "new-session", "-d", "-P", "-F", "#{pane_id} #{window_id}", "-e", "BCA_ID=worker"])
        .arg("-e")
        .arg(format!("BCA_TEST_SIGN_WORKER={}", root.display()))
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "sign_from_pane", "--nocapture"])
        .env("TMUX_TMPDIR", &root)
        .env_remove("TMUX")
        .output()
        .unwrap();
    struct Server<'a>(&'a Path, &'a Path);
    impl Drop for Server<'_> {
        fn drop(&mut self) {
            let _ = Command::new(self.0).arg("-S").arg(self.1).arg("kill-server").output();
        }
    }
    let _server = Server(&tmux, &socket);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let ids = String::from_utf8(out.stdout).unwrap();
    let (pane, window) = ids.trim().split_once(' ').unwrap();
    fs::write(root.join("tmux-origin.json"), serde_json::json!({"bin": tmux, "socket": "server", "path": socket}).to_string()).unwrap();
    fs::write(
        root.join("agents/worker.json"),
        serde_json::json!({
            "name":"worker","kind":"other","command":"worker","cwd":"/tmp","created_at":1,"status":"idle","status_since":1,
            "pane_id":pane,"window_id":window
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("tasks.json"),
        r#"{"tasks":[{"id":"t-mine","name":"Game","auto_name":false,"agents":["worker"]},{"id":"t-other","name":"Other","auto_name":false,"agents":["wrong"]}]}"#,
    )
    .unwrap();
    // Outside the pane, naming the conversation is not enough.
    let external = Command::new(BIN)
        .env("BCA_HOME", &root)
        .env("BCA_ID", "worker")
        .env("BCA_TMUX", "/does/not/exist")
        .env("TMUX_TMPDIR", &root)
        .args(["sign", "--task", "t-mine", "checked"])
        .output()
        .unwrap();
    assert!(!external.status.success());
    assert!(String::from_utf8_lossy(&external.stderr).contains("Could not verify a conversation"));

    fs::write(root.join("go"), "").unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !root.join("result").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let result = fs::read_to_string(root.join("result")).unwrap();
    assert!(result.starts_with("false false true "), "{result}");
    assert!(result.contains("Use your own terminal for a master sign-off"), "{result}");

    let report = bca(&root, &["signs", "Game"]);
    assert!(report.status.success());
    let text = String::from_utf8(report.stdout).unwrap();
    assert!(text.contains("Conversation worker · approved · Checked the game @12abcde"), "{text}");
    assert!(!bca(&root, &["signs", "Game", "extra"]).status.success());

    let status = bca(&root, &["status"]);
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(status.contains("Task sign-offs\nGame (t-mine) · awaiting master sign-off · Conversation worker"), "{status}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn status_and_signs_show_every_history_and_say_which_cannot_be_read() {
    let home = fresh("histories");
    fs::create_dir_all(home.join("signoffs")).unwrap();
    fs::write(
        home.join("tasks.json"),
        r#"{"tasks":[{"id":"t-1","name":"App game","auto_name":false,"agents":[]},{"id":"broken","name":"Broken","auto_name":false,"agents":[]},{"id":"t-quiet","name":"Quiet","auto_name":false,"agents":[]}]}"#,
    )
    .unwrap();
    let sign = serde_json::json!({"at": 1, "by": null, "task_id":"t-1","task":"App game","verdict":"changes","checked":"Checked App game","commit":null});
    fs::write(home.join("signoffs/t-1.jsonl"), format!("{sign}\n")).unwrap();
    fs::write(home.join("signoffs/broken.jsonl"), "{broken").unwrap();

    let histories = bca(&home, &["signs"]);
    assert!(histories.status.success());
    let histories = String::from_utf8(histories.stdout).unwrap();
    assert!(histories.contains("App game (t-1)\n") && histories.contains("Master (local record) · changes requested · Checked App game"), "{histories}");
    assert!(histories.contains("Sign-offs unavailable for task broken") && !histories.contains("Quiet"), "{histories}");
    assert!(!bca(&home, &["signs", "Broken"]).status.success());
    assert!(!bca(&home, &["signs", "Missing"]).status.success());

    let status = bca(&home, &["status"]);
    assert!(status.status.success());
    let report = String::from_utf8(status.stdout).unwrap();
    assert!(report.contains("App game (t-1) · changes requested · Master (local record)") && report.contains("broken"), "{report}");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn automatic_task_names_use_the_first_display_title_or_the_saved_task_name() {
    let root = fresh("titles");
    for (name, label) in [("plain", None), ("titled", Some("Design review"))] {
        let row = serde_json::json!({"name":name,"label":label,"kind":"other","command":"echo","cwd":"/tmp","created_at":1,"status":"idle","status_since":1});
        fs::write(root.join("agents").join(format!("{name}.json")), row.to_string()).unwrap();
    }
    let tasks = serde_json::json!({"tasks":[
        {"id":"t-a","name":"Project A","auto_name":true,"agents":["plain","titled"]},
        {"id":"t-b","name":"Project B","auto_name":true,"agents":["plain"]}]});
    fs::write(root.join("tasks.json"), tasks.to_string()).unwrap();
    assert!(bca(&root, &["signs", "Design review"]).status.success());
    assert!(bca(&root, &["signs", "Project B"]).status.success());
    assert!(!bca(&root, &["signs", "plain"]).status.success());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_sign_off_outside_any_conversation_is_refused_without_writing() {
    let home = fresh("outside");
    fs::write(home.join("tasks.json"), r#"{"tasks":[{"id":"t-1","name":"Game","auto_name":false,"agents":["a"]}]}"#).unwrap();
    let out = bca(&home, &["sign", "--task", "t-1", "checked"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--master --task"));
    // A master sign-off from a conversation's shell is refused before any dialog.
    let master = Command::new(BIN)
        .args(["sign", "--master", "--task", "t-1", "checked"])
        .env("BCA_HOME", &home)
        .env("BCA_ID", "a")
        .env("BCA_TMUX", "/does/not/exist")
        .env("TMUX_TMPDIR", &home)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&master.stderr).contains("Use your own terminal"));
    let usage = bca(&home, &["sign", "--master", "checked"]);
    assert!(String::from_utf8_lossy(&usage.stderr).contains("usage: bca sign"));
    assert!(!home.join("signoffs").exists());
    fs::remove_dir_all(home).unwrap();
}
