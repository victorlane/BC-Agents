#![cfg(unix)] // drives tmux and fake sh agents
//! `shifu ask` / `shifu reply` through the real CLI: a reply is read whole or not at all, and an answer is never
//! lost around the asker's timeout. Only tmux is replaced; nothing pumps the inbox, so queued rows stay on disk.

use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, os::unix::fs::PermissionsExt};

struct Home {
    root: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Home {
    fn new(case: &str) -> Home {
        let root = std::env::temp_dir().join(format!("shifu-ask-reply-{case}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("agents")).unwrap();
        fs::create_dir_all(root.join("asks")).unwrap();
        fs::write(root.join("system-language"), "en-US").unwrap();
        fs::write(root.join("tmux"), "#!/bin/sh\ncase \" $* \" in\n  *\" list-panes \"*) printf '%%1 0 @1 0\\tAsker\\n%%2 0 @2 0\\tTarget\\n' ;;\nesac\n").unwrap();
        fs::set_permissions(root.join("tmux"), fs::Permissions::from_mode(0o755)).unwrap();
        for (name, pane, window) in [("claude-asker", "%1", "@1"), ("claude-target", "%2", "@2")] {
            let record = json!({"name": name, "kind": "claude", "command": "claude", "cwd": "/test/work",
                "created_at": 100, "status": "running", "status_since": 100, "window_id": window, "pane_id": pane,
                "session_id": format!("session-{name}"), "last_message": null});
            fs::write(root.join(format!("agents/{name}.json")), record.to_string()).unwrap();
        }
        Home { root }
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shifu"));
        cmd.args(args)
            .env("SHIFU_HOME", &self.root)
            .env("SHIFU_SOCKET", "ask-reply-test")
            .env("SHIFU_TMUX", self.root.join("tmux"))
            .env_remove("SHIFU_ID")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// An ask record as `shifu ask` leaves it, with the given waiting PID and no asker of ours holding it.
    fn record(&self, id: &str, asker: Option<&str>, pid: u32) {
        let ask = json!({"id": id, "asker": asker, "asker_title": "Asker", "target_title": "Target",
            "question": "Which file?", "pid": pid});
        fs::write(self.root.join(format!("asks/{id}.json")), ask.to_string()).unwrap();
    }

    fn reply_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("asks/{id}.reply"))
    }

    /// Whether a row queued to `name` carries `text`.
    fn queued_to(&self, name: &str, text: &str) -> bool {
        self.times_queued(name, text) > 0
    }

    /// How many files under `name`'s inbox carry `text`.
    fn times_queued(&self, name: &str, text: &str) -> usize {
        fn walk(dir: &Path, text: &str) -> usize {
            fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| {
                let path = entry.path();
                if path.is_dir() { walk(&path, text) } else { usize::from(fs::read_to_string(&path).is_ok_and(|s| s.contains(text))) }
            }).sum()
        }
        walk(&self.root.join("inbox").join(name), text)
    }

    /// The original text of every row queued to `name`, read the way the app reads it.
    fn queued_texts(&self, name: &str) -> Vec<String> {
        fs::read_dir(self.root.join("inbox").join(name)).into_iter().flatten().flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| shifu::inbox::original_text(&serde_json::from_slice(&fs::read(e.path()).unwrap()).unwrap()).unwrap())
            .collect()
    }

    /// The single ask the target was sent.
    fn asked_id(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let ids: Vec<String> = fs::read_dir(self.root.join("asks")).unwrap().flatten()
                .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_string)).collect();
            if let [id] = ids.as_slice() { return id.clone(); }
            assert!(Instant::now() < deadline, "no ask record appeared");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn output(child: Child) -> String {
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// A finished, reaped process: its PID names nobody (until the system hands it out again).
fn gone_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

#[test]
fn a_reader_polling_while_the_reply_is_written_never_sees_part_of_it() {
    let home = Home::new("whole");
    let answer = "the whole answer ".repeat(4000);
    for round in 0..40 {
        let id = format!("ask-1-{round}");
        home.record(&id, None, gone_pid());
        let reply = home.reply_path(&id);
        let mut child = home.cli(&["reply", &id, &answer]).spawn().unwrap();
        // Read as fast as the asker could, until the reply is there.
        loop {
            if let Ok(text) = fs::read_to_string(&reply) {
                assert_eq!(text.len(), answer.len(), "round {round}: read part of the reply");
                break;
            }
            if child.try_wait().unwrap().is_some() && !reply.exists() {
                panic!("round {round}: reply was not saved: {:?}", child.wait_with_output());
            }
        }
        output(child);
    }
}

#[test]
fn a_late_reply_reaches_the_asker_even_when_its_pid_now_belongs_to_another_process() {
    let home = Home::new("reused");
    // The asker has stopped waiting, and its PID was handed to a live process (here, this test).
    home.record("ask-2-1", Some("claude-asker"), std::process::id());
    let mut child = home.cli(&["reply", "ask-2-1", "use the blue file"]).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !home.queued_to("claude-asker", "use the blue file") {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("reply finished ({status}) without queueing the answer to the asker: {:?}", child.wait_with_output());
        }
        assert!(Instant::now() < deadline, "answer never queued to the asker");
        std::thread::sleep(Duration::from_millis(50));
    }
    // It now waits for the app to deliver it; nothing runs the app here.
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_waiting_asker_gets_the_reply_as_its_result() {
    let home = Home::new("waiting");
    let ask = home.cli(&["ask", "claude-target", "--wait", "3", "Which file?"]).env("SHIFU_ID", "claude-asker").spawn().unwrap();
    let id = home.asked_id();
    let reply = output(home.cli(&["reply", &id, "use the blue file"]).spawn().unwrap());
    assert!(reply.contains("it is waiting"), "{reply}");
    let asked = output(ask);
    assert!(asked.contains("replied:\nuse the blue file"), "{asked}");
    assert!(!home.queued_to("claude-asker", "use the blue file"));
}

#[test]
fn a_reply_around_the_asker_deadline_is_taken_once_never_dropped() {
    // The asker spends --wait seconds on delivery (nothing delivers here), then --wait seconds waiting for the
    // answer; replies land before, at and after that deadline.
    let offsets = [1500u64, 1900, 2000, 2050, 2100, 2200, 2300, 2400, 2500, 2600, 3000];
    let runs: Vec<_> = offsets.iter().map(|&offset| std::thread::spawn(move || {
        let home = Home::new(&format!("deadline-{offset}"));
        let start = Instant::now();
        let ask = home.cli(&["ask", "claude-target", "--wait", "1", "Which file?"]).env("SHIFU_ID", "claude-asker").spawn().unwrap();
        let id = home.asked_id();
        std::thread::sleep(Duration::from_millis(offset).saturating_sub(start.elapsed()));
        let mut reply = home.cli(&["reply", &id, "use the blue file"]).spawn().unwrap();
        let asked = output(ask);
        let printed = asked.contains("replied:\nuse the blue file");
        let deadline = Instant::now() + Duration::from_secs(15);
        let queued = loop {
            if home.queued_to("claude-asker", "use the blue file") { break true; }
            if reply.try_wait().unwrap().is_some() { break home.queued_to("claude-asker", "use the blue file"); }
            assert!(Instant::now() < deadline, "offset {offset}: reply never finished");
            std::thread::sleep(Duration::from_millis(20));
        };
        let _ = reply.kill();
        let said = String::from_utf8(reply.wait_with_output().unwrap().stdout).unwrap();
        assert!(printed != queued, "offset {offset}: printed by ask {printed}, queued {queued}\nask: {asked}\nreply: {said}");
        if printed { assert!(said.contains("it is waiting"), "offset {offset}: {said}"); }
    })).collect();
    for run in runs { run.join().unwrap(); }
}

/// Wait for `child` to exit, killing it after `seconds`; `None` when it had to be killed.
fn finish_within(mut child: Child, seconds: u64) -> Option<std::process::Output> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Some(child.wait_with_output().unwrap())
}

#[test]
fn a_reply_returns_even_while_nobody_reads_the_askers_output_yet() {
    let home = Home::new("undrained");
    // Longer than a pipe holds, so the asker's print waits for its reader.
    let answer = "x".repeat(100_000);
    let mut ask = home.cli(&["ask", "claude-target", "--wait", "3", "Which file?"]).env("SHIFU_ID", "claude-asker").spawn().unwrap();
    let id = home.asked_id();
    // A caller that reads the answer only after `shifu reply` returns.
    let reply = finish_within(home.cli(&["reply", &id, &answer]).spawn().unwrap(), 20);
    let mut printed = String::new();
    std::io::Read::read_to_string(&mut ask.stdout.take().unwrap(), &mut printed).unwrap();
    assert!(ask.wait().unwrap().success());
    let reply = reply.expect("shifu reply blocked until the asker's output was read");
    assert!(String::from_utf8_lossy(&reply.stdout).contains("it is waiting"), "{reply:?}");
    assert!(printed.contains(&answer), "the asker did not print the whole answer");
    assert!(!home.queued_to("claude-asker", "xxxxxxxxxx"));
}

#[test]
fn an_asker_that_cannot_print_the_answer_still_gets_it_once_in_its_conversation() {
    let home = Home::new("closed");
    let mut ask = home.cli(&["ask", "claude-target", "--wait", "3", "Which file?"]).env("SHIFU_ID", "claude-asker").spawn().unwrap();
    drop(ask.stdout.take()); // Whoever ran `shifu ask` stopped reading: printing fails with a broken pipe.
    let id = home.asked_id();
    let reply = finish_within(home.cli(&["reply", &id, "use the blue file"]).spawn().unwrap(), 20).expect("reply hung");
    assert!(reply.status.success(), "{reply:?}");
    let ask = finish_within(ask, 20).expect("ask hung");
    assert!(!ask.status.success(), "ask could not print, yet reported success: {ask:?}");
    assert_eq!(home.times_queued("claude-asker", "use the blue file"), 1, "reply: {reply:?}\nask: {ask:?}");
}

/// A long answer cannot go through the queue whole; the asking conversation gets one note pointing at the reply file,
/// which holds all of it.
fn assert_pointed_once(home: &Home, id: &str, answer: &str) {
    let reply = home.reply_path(id);
    assert_eq!(fs::read_to_string(&reply).unwrap(), answer);
    let texts = home.queued_texts("claude-asker");
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains(&reply.display().to_string()) && texts[0].contains("Which file?"), "{}", texts[0]);
}

#[test]
fn a_long_answer_the_asker_cannot_print_reaches_its_conversation_as_a_pointer() {
    let home = Home::new("closed-long");
    let answer = "y".repeat(20 * 1024);
    let mut ask = home.cli(&["ask", "claude-target", "--wait", "3", "Which file?"]).env("SHIFU_ID", "claude-asker").spawn().unwrap();
    drop(ask.stdout.take());
    let id = home.asked_id();
    let reply = finish_within(home.cli(&["reply", &id, &answer]).spawn().unwrap(), 20).expect("reply hung");
    assert!(reply.status.success(), "{reply:?}");
    let ask = finish_within(ask, 20).expect("ask hung");
    assert!(!ask.status.success(), "{ask:?}");
    assert_pointed_once(&home, &id, &answer);
}

#[test]
fn a_long_late_answer_reaches_the_asker_as_a_pointer() {
    let home = Home::new("late-long");
    let answer = "z".repeat(20 * 1024);
    home.record("ask-3-1", Some("claude-asker"), gone_pid());
    let mut child = home.cli(&["reply", "ask-3-1", &answer]).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while home.queued_texts("claude-asker").is_empty() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("reply finished ({status}) without queueing anything: {:?}", child.wait_with_output());
        }
        assert!(Instant::now() < deadline, "nothing queued to the asker");
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert_pointed_once(&home, "ask-3-1", &answer);
}
