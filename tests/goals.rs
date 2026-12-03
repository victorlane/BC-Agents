#![cfg(unix)] // drives tmux and a fake sh "claude"
//! A whole goal run end to end with a fake `claude`: `bca goal new --no-review` starts a planning conversation, the
//! fake planner writes plan.json, two sub-goals run one after the other (b depends on a) in worktrees of their own,
//! each fake session writes a transcript with Claude Code's "goal met" entry and ends its turn through the hook,
//! BC Agents runs each check, merges into the run branch, runs the final check and finishes. Isolated: own BCA_HOME,
//! tmux socket and TMUX_TMPDIR; HOME is the user's but nothing under it is touched.
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Answers the planner brief with plan.json and each `/goal` with the file it asks for, a transcript with a met
/// goal_status entry (the shape a real Claude Code 2.1.335 run wrote) and the turn's hooks.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
B="$GOAL_TEST_BCA"
hook() { printf '%s' "$2" | "$B" hook claude "$1"; }
hook SessionStart "{\"session_id\":\"s-$BCA_ID\",\"source\":\"startup\"}"
while IFS= read -r line; do
  plan=$(printf '%s' "$line" | sed -n 's/^Write the plan as JSON to \(.*\) in exactly this shape:$/\1/p')
  if [ -n "$plan" ]; then
    hook UserPromptSubmit "{\"session_id\":\"s-$BCA_ID\",\"prompt\":\"plan\"}"
    cp "$GOAL_TEST_PLAN" "$plan"
    hook Stop "{\"session_id\":\"s-$BCA_ID\"}"
    continue
  fi
  file=$(printf '%s' "$line" | sed -n 's/^\/goal create \([a-z.-]*\).*/\1/p')
  if [ -n "$file" ]; then
    hook UserPromptSubmit "{\"session_id\":\"s-$BCA_ID\",\"prompt\":\"goal\"}"
    echo done > "$file"
    t="$GOAL_TEST_DIR/$BCA_ID.jsonl"
    echo '{"type":"attachment","attachment":{"type":"goal_status","met":false,"sentinel":true}}' >> "$t"
    echo '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Created it."}]}}' >> "$t"
    echo '{"type":"attachment","attachment":{"type":"goal_status","met":true,"reason":"The file exists","iterations":1}}' >> "$t"
    hook Stop "{\"session_id\":\"s-$BCA_ID\",\"transcript_path\":\"$t\"}"
  fi
done
"#;

const PLAN: &str = r#"{"subgoals":[
  {"id":"a","title":"File a","condition":"create file-a.txt in the worktree","check":"test -f file-a.txt"},
  {"id":"b","title":"File b","condition":"create file-b.txt in the worktree","check":"test -f file-a.txt && test -f file-b.txt","depends_on":["a"]}
], "check":"test -f file-a.txt && test -f file-b.txt"}"#;

#[test]
fn a_goal_runs_from_plan_to_finished_with_a_fake_claude() {
    // tmux socket paths must be short.
    let root = PathBuf::from(format!("/tmp/bca-goal-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("bin")).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = format!("bca-goal-test-{}", std::process::id());
    let home = root.join("home");
    let result = std::panic::catch_unwind(|| run(&root, &home, &socket));
    let _ = Command::new(bca::tmux::find_tmux_bin()).env("TMUX_TMPDIR", &root).args(["-L", &socket, "kill-server"]).output();
    if result.is_ok() {
        let _ = fs::remove_dir_all(&root);
    } else {
        eprintln!("journal:\n{}", fs::read_to_string(find_journal(&home).unwrap_or_default()).unwrap_or_default());
    }
    result.unwrap();
}

fn find_journal(home: &Path) -> Option<PathBuf> {
    fs::read_dir(home.join("goal-runs")).ok()?.flatten().map(|e| e.path().join("journal.md")).find(|p| p.is_file())
}

fn run(root: &Path, home: &Path, socket: &str) {
    let (origin, proj) = (root.join("origin.git"), root.join("proj"));
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    fs::create_dir_all(&proj).unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["config", "user.name", "t"]);
    git(&proj, &["config", "user.email", "t@t"]);
    git(&proj, &["config", "commit.gpgsign", "false"]);
    fs::write(proj.join("README.md"), "hello\n").unwrap();
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-qm", "start"]);
    git(&proj, &["remote", "add", "origin", origin.to_str().unwrap()]);

    let fake = root.join("bin/claude");
    fs::write(&fake, FAKE_CLAUDE).unwrap();
    fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fs::write(root.join("plan.json"), PLAN).unwrap();
    let bca = env!("CARGO_BIN_EXE_bca");
    let path = format!("{}:{}", root.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new(bca)
        .args(["goal", "new", "--no-review", "--parallel", "2", "Make", "files", "a", "and", "b"])
        .current_dir(&proj)
        .env("BCA_HOME", home)
        .env("BCA_SOCKET", socket)
        .env("TMUX_TMPDIR", root)
        .env("BCA_APP_BCA", bca)
        .env("PATH", path)
        .env("GOAL_TEST_BCA", bca)
        .env("GOAL_TEST_PLAN", root.join("plan.json"))
        .env("GOAL_TEST_DIR", root)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let state_path = home.join("goal-runs").join(&id).join("state.json");
    let deadline = Instant::now() + Duration::from_secs(120);
    let state = loop {
        let state: Value = fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        if state["state"] == "finished" {
            break state;
        }
        assert!(Instant::now() < deadline, "not finished in time: {state:#}");
        std::thread::sleep(Duration::from_millis(300));
    };
    assert_eq!(state["subgoals"][0]["state"], "done");
    assert_eq!(state["subgoals"][1]["state"], "done");
    assert_eq!(state["final_check"]["ok"], true);
    let branch = state["run_branch"].as_str().unwrap();
    assert!(branch.starts_with("bca/goal/"), "{branch}");
    assert_eq!(git(&proj, &["show", &format!("{branch}:file-a.txt")]), "done");
    assert_eq!(git(&proj, &["show", &format!("{branch}:file-b.txt")]), "done");
    assert_eq!(state["subgoals"][1]["branch"].as_str().unwrap(), format!("bca/{}/b", branch.trim_start_matches("bca/goal/")));
    assert_eq!(git(&proj, &["branch", "--show-current"]), "main", "the project's own checkout is never moved");
    assert!(!proj.join("file-a.txt").exists());
    let journal = fs::read_to_string(home.join("goal-runs").join(&id).join("journal.md")).unwrap();
    assert!(journal.contains("a: check passed.") && journal.contains("b done: merged"), "{journal}");
}
