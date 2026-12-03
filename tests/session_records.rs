#![cfg(unix)] // drives tmux and fake sh agents
//! Records of live agents survive a tmux query that failed, and simultaneous launches each get their own name.
//! Only tmux is replaced: a script that answers like tmux and counts what it was asked.

use bca::{actions::{self, Action}, agent::{self, Agent, Kind}, app_session::{self, Config}, status::Status, tmux::Tmux};
use std::{fs, os::unix::fs::PermissionsExt, path::{Path, PathBuf}, process::Command};

const TEST: &str = "session_records";

fn config(home: &Path) -> Config {
    Config { home: home.to_path_buf(), socket: "isolated-test".into(), bca_bin: env!("CARGO_BIN_EXE_bca").into(), user_statusline: None }
}

/// Saves `a` and returns it as saved (with the revision the save gave it).
fn saved(a: &Agent) -> Agent {
    agent::save(a).unwrap();
    agent::load(&a.name).unwrap().unwrap()
}

fn live(home: &Path, name: &str, pane: &str) -> Agent {
    Agent {
        name: name.into(), kind: Kind::Claude, command: "claude".into(), cwd: home.to_string_lossy().into(), created_at: 100,
        status: Status::Running, status_since: 100, pane_id: Some(pane.into()), window_id: Some("@1".into()),
        session_id: Some("first-conversation".into()), last_message: None, waiting_for: None, approval: None,
        model: None, effort: None, label: None, prompted: None, turn_done: false, rev: 0,
    }
}

/// One scenario, run in a child process with its own `BCA_HOME` and fake tmux.
fn scenario(name: &str) {
    let home = agent::bca_home();
    let project = home.join("proj");
    fs::create_dir_all(&project).unwrap();
    let cfg = config(&home);
    let first = live(&home, "claude-first", "%1");
    match name {
        // list-panes fails every time with something other than "no server": nothing may be rewritten.
        "query-fails" => {
            let first = saved(&first);
            let err = app_session::create_agent(&cfg, "claude", project.to_str().unwrap(), None, None).unwrap_err();
            assert!(err.contains("could not list panes"), "{err}");
            assert_eq!(agent::load("claude-first").unwrap().unwrap(), first);
            assert_eq!(agent::list().0.len(), 1, "the failed launch left its record behind");
            // Resume of the live agent must not treat the unanswered query as "exited".
            let err = app_session::resume_agent(&cfg, "claude-first").unwrap_err();
            assert!(err.contains("could not list panes"), "{err}");
            assert_eq!(agent::load("claude-first").unwrap().unwrap(), first);
            assert!(!home.join("new-session.log").exists(), "a session was started");
            let close = actions::run(&Tmux::from_env(), &cfg.bca_bin, Action::Close, &first.name, "@1");
            assert!(close.unwrap_err().contains("could not list panes"));
            assert_eq!(agent::load(&first.name).unwrap().unwrap(), first);
            assert!(app_session::kill_agent(&first.name).unwrap_err().contains("could not list panes"));
            assert_eq!(agent::load(&first.name).unwrap().unwrap(), first);
            assert!(!home.join("killed.log").exists());
        }
        // One failed query, then tmux answers again and lists the first agent's pane.
        "query-fails-once" => {
            let first = saved(&first);
            let second = app_session::create_agent(&cfg, "claude", project.to_str().unwrap(), None, None).unwrap();
            assert_eq!(agent::load("claude-first").unwrap().unwrap(), first);
            assert_eq!(agent::load(&second).unwrap().unwrap().pane_id.as_deref(), Some("%new"));
        }
        // tmux says no server runs: the old ids are stale and are cleared, as before.
        "no-server" => {
            let first = saved(&first);
            app_session::create_agent(&cfg, "claude", project.to_str().unwrap(), None, None).unwrap();
            let lost = agent::load("claude-first").unwrap().unwrap();
            assert_eq!((lost.pane_id, lost.status), (None, Status::Exited));
            assert_eq!(lost.session_id.as_deref(), Some("first-conversation"));
        }
        "cli-cold-start" | "workbench-cold-start" => {
            let first = live(&home, "claude-first", "%2");
            let first = saved(&first);
            let mut cli = Command::new(&cfg.bca_bin);
            if name == "cli-cold-start" {
                cli.args(["new", "sh", project.to_str().unwrap()]);
            } else {
                // Exercise the workbench startup without attaching a foreground tmux client. Named: plain `bca`
                // opens the desktop app when one is installed (`cmd_app`), which a test must never do.
                cli.arg("workbench").env("TMUX", "/tmp/isolated-test,1,0");
            }
            let out = cli.output().unwrap();
            assert!(out.status.success(), "{out:?}");
            let old = agent::load(&first.name).unwrap().unwrap();
            assert_eq!((old.pane_id, old.window_id, old.status), (None, None, Status::Exited));
            assert_eq!(old.session_id, first.session_id);
            if name == "cli-cold-start" {
                let new = agent::load("sh-proj").unwrap().unwrap();
                assert_eq!(new.pane_id.as_deref(), Some("%2"), "the new server reused the pane ID");
            }
        }
        "close-fails" => {
            let first = saved(&first);
            fs::write(home.join("reject-close"), "").unwrap();
            let close = || actions::run(&Tmux::from_env(), &cfg.bca_bin, Action::Close, &first.name, "@1");
            assert!(close().unwrap_err().contains("close failed"));
            assert_eq!(agent::load(&first.name).unwrap().unwrap(), first);
            assert!(app_session::kill_agent(&first.name).unwrap_err().contains("close failed"));
            assert_eq!(agent::load(&first.name).unwrap().unwrap(), first);
            fs::remove_file(home.join("reject-close")).unwrap();
            // Duplicate pane IDs can survive an upgrade from a previously affected release.
            let newer = live(&home, "claude-second", "%1");
            agent::save(&newer).unwrap();
            assert!(close().unwrap_err().contains("multiple conversations"));
            assert!(!home.join("killed.log").exists());
            agent::remove(&newer.name).unwrap();
            close().unwrap();
            assert!(agent::load(&first.name).unwrap().is_none());
            let first = saved(&first);
            app_session::kill_agent(&first.name).unwrap();
            assert!(agent::load(&first.name).unwrap().is_none());
        }
        // Several launches at once in one folder (see `concurrent_launches_get_distinct_names`).
        "launch" => {
            let created = app_session::create_agent(&cfg, "claude", project.to_str().unwrap(), None, None);
            fs::write(home.join(format!("result-{}", std::process::id())), format!("{created:?}")).unwrap();
            created.unwrap();
        }
        // A failed launch takes back only its own reservation.
        "release-own" => {
            let fresh = |n: String| Agent { name: n, pane_id: None, window_id: None, ..live(&home, "", "") };
            let (record, _launch) = agent::reserve(&[], "claude", &project, fresh).unwrap();
            assert_eq!(record.name, "claude-proj");
            // The name is already taken: the next reservation moves on.
            let (next, launch) = agent::reserve(&[], "claude", &project, fresh).unwrap();
            assert!(agent::launching(&next.name), "a held reservation reads as a launch in progress");
            drop(launch);
            assert!(!agent::launching(&next.name));
            assert_eq!(next.name, "claude-proj-2");
            // Someone else's successful start now owns claude-proj (a pane is recorded): release leaves it.
            let other = Agent { pane_id: Some("%7".into()), ..record.clone() };
            let other = saved(&other);
            agent::release(&record).unwrap();
            assert_eq!(agent::load("claude-proj").unwrap(), Some(other));
            // Still this launch's own: released.
            agent::release(&next).unwrap();
            assert_eq!(agent::load("claude-proj-2").unwrap(), None);
        }
        // A launcher died after reserving its name, before tmux: Starting, no pane, nobody launching it.
        "abandoned" => {
            let left = Agent { name: "claude-left".into(), pane_id: None, window_id: None, status: Status::Starting, ..live(&home, "", "") };
            agent::save(&left).unwrap();
            fs::write(home.join("agents/.launch-claude-left.lock"), "").unwrap(); // its lock file, no longer held
            assert!(agent::abandoned(&left));
            // Shown as exited in every status view, not only after a cold start.
            assert_eq!(left.effective_status(&Default::default()), Status::Exited);
            app_session::create_agent(&cfg, "claude", project.to_str().unwrap(), None, None).unwrap();
            let cleared = agent::load("claude-left").unwrap().unwrap();
            assert_eq!((cleared.pane_id, cleared.status), (None, Status::Exited));
            // Even without a cold start, Resume does not call it running.
            agent::save(&left).unwrap();
            app_session::resume_agent(&cfg, "claude-left").unwrap();
            assert!(agent::load("claude-left").unwrap().unwrap().pane_id.is_some());
        }
        // Resume `claude-proj` once its record exists, whatever it says then; report the outcome.
        "resume" => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while agent::load("claude-proj").unwrap().is_none() {
                assert!(std::time::Instant::now() < deadline, "no record to resume");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let outcome = app_session::resume_agent(&cfg, "claude-proj");
            fs::write(home.join(format!("result-{}", std::process::id())), format!("{outcome:?}")).unwrap();
        }
        // Three launches of one agent: the one that waited is visible once it holds the lock, and a third waits.
        "launch-lock" => {
            use std::sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc};
            use std::time::Duration;
            let wait = || std::thread::sleep(Duration::from_millis(300));
            let first = agent::Launch::begin("x").unwrap();
            let (b_got, b_holds) = (Arc::new(AtomicBool::new(false)), mpsc::channel::<()>());
            let b = { let got = b_got.clone(); let done = b_holds.1;
                std::thread::spawn(move || { let held = agent::Launch::begin("x").unwrap(); got.store(true, Ordering::SeqCst); done.recv().unwrap(); drop(held); }) };
            wait();
            assert!(!b_got.load(Ordering::SeqCst), "B got in while A held the launch");
            drop(first);
            wait();
            assert!(b_got.load(Ordering::SeqCst), "B never got the launch");
            assert!(agent::launching("x"), "B holds the launch but it does not show");
            let c_got = Arc::new(AtomicBool::new(false));
            let c = { let got = c_got.clone(); std::thread::spawn(move || { let _held = agent::Launch::begin("x").unwrap(); got.store(true, Ordering::SeqCst); }) };
            wait();
            assert!(!c_got.load(Ordering::SeqCst), "C got in while B held the launch");
            b_holds.0.send(()).unwrap();
            b.join().unwrap();
            c.join().unwrap();
            assert!(c_got.load(Ordering::SeqCst));
            assert!(!agent::launching("x"));
        }
        other => panic!("unknown scenario {other}"),
    }
}

/// tmux stand-in. `list-panes` follows `$BCA_HOME/list-panes` (fail, fail-once, none, or a pane table);
/// `new-session` refuses a session name that already exists, like tmux, after a pause that lets launches overlap.
const FAKE_TMUX: &str = r#"#!/bin/sh
state="$BCA_HOME/list-panes"
case " $* " in
  *" list-panes "*)
    mode=$(cat "$state" 2>/dev/null)
    if [ "$mode" = cold ]; then
      # A real server: none until a session exists, then one live pane per session.
      if [ -z "$(ls "$BCA_HOME/sessions")" ]; then
        # The launcher that holds this answer while another starts the server (see `cold_start_race`).
        if [ -n "$BCA_TEST_SLOW_PROBE" ]; then sleep "$BCA_TEST_SLOW_PROBE"; fi
        echo "no server running on /private/tmp/tmux-501/isolated-test" >&2; exit 1
      fi
      for s in "$BCA_HOME"/sessions/*; do cat "$s/pane"; done
      exit 0
    fi
    case "$mode" in
      fail) echo "server exited unexpectedly" >&2; exit 1 ;;
      fail-once) echo "%1 0 @1 0" > "$state"; echo "lost server" >&2; exit 1 ;;
      none) echo "no server running on /private/tmp/tmux-501/isolated-test" >&2; exit 1 ;;
      *) printf '%s\n' "$mode" ;;
    esac ;;
  *" has-session "*)
    if [ "$(cat "$state")" = cold ]; then [ -d "$BCA_HOME/sessions/bca" ]; fi ;;
  *" new-session "*)
    session=""; prev=""
    for a do [ "$prev" = "-s" ] && session="$a"; prev="$a"; done
    sleep 0.2
    # The launch held just before its session exists (see `resume_waits_for_a_launch_in_progress`).
    if [ -n "$BCA_TEST_SLOW_NEW" ]; then sleep 0.8; fi
    mkdir "$BCA_HOME/sessions/$session" 2>/dev/null || { echo "duplicate session: $session" >&2; exit 1; }
    echo "$session" >> "$BCA_HOME/new-session.log"
    if [ "$(cat "$state")" = cold ]; then
      n=$(ls "$BCA_HOME/sessions" | wc -l | tr -d ' ')
      echo "%$n 0 @$n 0" > "$BCA_HOME/sessions/$session/pane"
      printf '%%%s @%s\n' "$n" "$n"
    else
      printf '%%new @new\n'
    fi ;;
  *" new-window "*)
    if [ "$(cat "$state")" = cold ]; then
      n=$(( $(ls "$BCA_HOME/sessions" | wc -l | tr -d ' ') + 1 ))
      mkdir "$BCA_HOME/sessions/window-$n"; echo "%$n 0 @$n 0" > "$BCA_HOME/sessions/window-$n/pane"
      printf '@%s %%%s\n' "$n" "$n"
    else
      printf '@7 %%7\n'
    fi ;;
  *" split-window "*)
    if [ -n "$BCA_TEST_SPLIT_FAILS" ]; then echo "create pane failed: pane too small" >&2; exit 1; fi ;;
  *" kill-pane "*|*" kill-session "*)
    if [ -e "$BCA_HOME/reject-close" ]; then echo "close failed" >&2; exit 1; fi
    echo "$*" >> "$BCA_HOME/killed.log"
    # As in tmux, the killed pane is no longer listed (one-pane servers here; `cold` lists its sessions).
    if [ "$(cat "$state")" != cold ]; then : > "$state"; fi ;;
  *" kill-window "*) echo "$*" >> "$BCA_HOME/killed.log" ;;
esac
"#;

struct Fixture { root: PathBuf, tmux: PathBuf }

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("bca-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let tmux = root.join("tmux");
        fs::write(&tmux, FAKE_TMUX).unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
        Fixture { root, tmux }
    }

    fn home(&self, scenario: &str, list_panes: &str) -> PathBuf {
        let home = self.root.join(scenario);
        fs::create_dir_all(home.join("sessions")).unwrap();
        fs::write(home.join("list-panes"), list_panes).unwrap();
        home
    }

    fn child(&self, scenario: &str, home: &Path) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", TEST, "--nocapture"])
            .env("BCA_TEST_SESSION_RECORDS", scenario).env("BCA_HOME", home).env("BCA_SOCKET", "isolated-test")
            .env("BCA_TMUX", &self.tmux).env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_ID");
        cmd
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.root); }
}

#[test]
fn session_records() {
    if let Ok(name) = std::env::var("BCA_TEST_SESSION_RECORDS") {
        return scenario(&name);
    }
    let fx = Fixture::new("session-records");
    for (name, list_panes) in [
        ("query-fails", "fail"), ("query-fails-once", "fail-once"), ("no-server", "none"),
        ("cli-cold-start", "cold"), ("workbench-cold-start", "cold"), ("close-fails", "%1 0 @1 0"),
        ("release-own", ""), ("abandoned", "cold"), ("launch-lock", ""),
    ] {
        let home = fx.home(name, list_panes);
        let out = fx.child(name, &home).output().unwrap();
        assert!(out.status.success(), "{name}: {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn concurrent_launches_get_distinct_names() {
    if std::env::var_os("BCA_TEST_SESSION_RECORDS").is_some() {
        return;
    }
    let fx = Fixture::new("concurrent-launch");
    let home = fx.home("launch", "%0 0 @0 0");
    let children: Vec<_> = (0..4).map(|_| {
        let mut cmd = fx.child("launch", &home);
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap()
    }).collect();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    let mut started: Vec<String> = fs::read_to_string(home.join("new-session.log")).unwrap().lines().map(String::from).collect();
    started.sort();
    assert_eq!(started, ["claude-proj", "claude-proj-2", "claude-proj-3", "claude-proj-4"]);
    // Every started session still has its record, with the pane it was given.
    let records: Vec<Agent> = fs::read_dir(home.join("agents")).unwrap().flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| serde_json::from_str(&fs::read_to_string(e.path()).unwrap()).unwrap()).collect();
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|r| r.pane_id.as_deref() == Some("%new")));
}

/// Launcher A gets tmux's genuine "no server" answer and holds it while launcher B starts the server and records
/// its pane; then A goes on. A must not take B for lost (review #2, follow-up to item 1).
#[test]
fn cold_start_race() {
    if std::env::var_os("BCA_TEST_SESSION_RECORDS").is_some() {
        return;
    }
    let fx = Fixture::new("cold-start-race");
    let home = fx.home("launch", "cold");
    let mut slow = fx.child("launch", &home);
    let a = slow.env("BCA_TEST_SLOW_PROBE", "0.8").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let b = fx.child("launch", &home).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    for child in [a, b] {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    let load = |name: &str| -> Agent { serde_json::from_str(&fs::read_to_string(home.join("agents").join(format!("{name}.json"))).unwrap()).unwrap() };
    for name in ["claude-proj", "claude-proj-2"] {
        let record = load(name);
        assert!(record.pane_id.is_some() && record.status != Status::Exited, "{name} was taken for lost: {record:?}");
    }
    assert_ne!(load("claude-proj").pane_id, load("claude-proj-2").pane_id);
}

/// `bca new` whose window fails after its pane was recorded (the sidebar split): the window is rolled back and
/// so is the record, and the next launch takes the same name (review #2, follow-up to item 2).
#[test]
fn cli_launch_that_fails_after_its_pane_leaves_no_record() {
    if std::env::var_os("BCA_TEST_SESSION_RECORDS").is_some() {
        return;
    }
    let fx = Fixture::new("cli-rollback");
    let home = fx.home("cli", "");
    let project = home.join("cat-demo");
    fs::create_dir_all(&project).unwrap();
    for _ in 0..2 {
        let out = Command::new(env!("CARGO_BIN_EXE_bca"))
            .args(["new", "sh", project.to_str().unwrap()])
            .env("BCA_TEST_SPLIT_FAILS", "1").env("BCA_HOME", &home).env("BCA_SOCKET", "isolated-test").env("BCA_TMUX", &fx.tmux)
            .env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_ID")
            .output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("split") || String::from_utf8_lossy(&out.stderr).contains("pane"), "{}", String::from_utf8_lossy(&out.stderr));
        let left: Vec<_> = fs::read_dir(home.join("agents")).unwrap().flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json")).map(|e| e.file_name()).collect();
        assert!(left.is_empty(), "records left behind: {left:?}");
    }
    let killed = fs::read_to_string(home.join("killed.log")).unwrap();
    assert_eq!(killed.lines().count(), 2);
    assert!(killed.lines().all(|l| l.contains("@7")));
}

/// The same as `cold_start_race`, with the second launch made by `bca new` (the CLI) on the same home and socket.
#[test]
fn cold_start_race_between_desktop_and_cli() {
    if std::env::var_os("BCA_TEST_SESSION_RECORDS").is_some() {
        return;
    }
    let fx = Fixture::new("cold-start-mixed");
    let home = fx.home("launch", "cold");
    let desktop = fx.child("launch", &home).env("BCA_TEST_SLOW_PROBE", "0.8")
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let cli = Command::new(env!("CARGO_BIN_EXE_bca"))
        .args(["new", "sh", home.join("proj").to_str().unwrap()])
        .env("BCA_HOME", &home).env("BCA_SOCKET", "isolated-test").env("BCA_TMUX", &fx.tmux)
        .env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_ID")
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    for child in [desktop, cli] {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    let load = |name: &str| -> Agent { serde_json::from_str(&fs::read_to_string(home.join("agents").join(format!("{name}.json"))).unwrap()).unwrap() };
    for name in ["claude-proj", "sh-proj"] {
        let record = load(name);
        assert!(record.pane_id.is_some() && record.status != Status::Exited, "{name} was taken for lost: {record:?}");
    }
}

fn results(home: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(home).unwrap().flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("result-"))
        .map(|e| fs::read_to_string(e.path()).unwrap()).collect();
    found.sort();
    found
}

/// A create is held just before its session exists; a Resume of the same agent reads its Starting record and
/// looks at tmux (no server yet) meanwhile. Resume must wait for that launch and then see the agent running.
#[test]
fn resume_waits_for_a_launch_in_progress() {
    if std::env::var_os("BCA_TEST_SESSION_RECORDS").is_some() {
        return;
    }
    let fx = Fixture::new("resume-vs-create");
    let home = fx.home("launch", "cold");
    let create = fx.child("launch", &home).env("BCA_TEST_SLOW_NEW", "1")
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    // Resume's "no server" answer is held until well after the create has finished.
    let resume = fx.child("resume", &home).env("BCA_TEST_SLOW_PROBE", "2")
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    for child in [create, resume] {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    let outcomes = results(&home);
    assert!(outcomes.iter().any(|o| o.contains("still running")), "{outcomes:?}");
    let record: Agent = serde_json::from_str(&fs::read_to_string(home.join("agents/claude-proj.json")).unwrap()).unwrap();
    assert!(record.pane_id.is_some() && record.status != Status::Exited, "the live agent was overwritten: {record:?}");
    assert_eq!(fs::read_to_string(home.join("new-session.log")).unwrap().lines().count(), 1);
}

/// Two Resumes of one exited agent with no pane: the first is held just before its session exists. The second
/// must not take the first one's Starting record for abandoned and start it again.
#[test]
fn two_resumes_start_the_agent_once() {
    if std::env::var_os("BCA_TEST_SESSION_RECORDS").is_some() {
        return;
    }
    let fx = Fixture::new("resume-vs-resume");
    let home = fx.home("launch", "cold");
    fs::create_dir_all(home.join("agents")).unwrap();
    let exited = Agent { name: "claude-proj".into(), pane_id: None, window_id: None, status: Status::Exited, ..live(&home, "", "") };
    fs::write(home.join("agents/claude-proj.json"), serde_json::to_string(&exited).unwrap()).unwrap();
    let first = fx.child("resume", &home).env("BCA_TEST_SLOW_NEW", "1")
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let second = fx.child("resume", &home)
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    for child in [first, second] {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    let outcomes = results(&home);
    assert_eq!(outcomes.iter().filter(|o| *o == "Ok(())").count(), 1, "{outcomes:?}");
    assert!(outcomes.iter().any(|o| o.contains("still running")), "{outcomes:?}");
    let record: Agent = serde_json::from_str(&fs::read_to_string(home.join("agents/claude-proj.json")).unwrap()).unwrap();
    assert!(record.pane_id.is_some() && record.status != Status::Exited, "the live agent was overwritten: {record:?}");
    assert_eq!(fs::read_to_string(home.join("new-session.log")).unwrap().lines().count(), 1);
}
