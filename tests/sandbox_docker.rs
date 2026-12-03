#![cfg(unix)] // drives tmux and Docker
//! Isolated mode against a real Docker engine, with `claude` in the image replaced by a fake
//! (`tests/fixtures/sandbox/fake-claude.sh`): no model, no login, no network. Skipped, and says so, when Docker does
//! not answer or the agent image `bc-agents/agent:<version>` is not built (`bca sandbox image build`). Everything it
//! makes (a test image, a container, a home volume, a tmux server, a folder in /tmp) is removed at the end.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const BCA: &str = env!("CARGO_BIN_EXE_bca");

fn docker(args: &[&str]) -> Output {
    Command::new("docker").args(args).output().expect("docker")
}

fn run(dir: &Path, program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Env {
    root: PathBuf,
    socket: String,
    image: String,
    volume: String,
}

impl Env {
    fn bca(&self, args: &[&str]) -> Output {
        Command::new(BCA)
            .args(args)
            .env("BCA_HOME", self.root.join("home"))
            .env("BCA_SOCKET", &self.socket)
            .env("TMUX_TMPDIR", &self.root)
            .env("BCA_SANDBOX_IMAGE", &self.image)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .current_dir(self.root.join("proj"))
            .output()
            .unwrap()
    }

    fn tmux(&self, args: &[&str]) {
        let _ = Command::new(bca::tmux::find_tmux_bin()).env("TMUX_TMPDIR", &self.root).args(["-L", &self.socket]).args(args).output();
    }

    fn record(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.root.join("home/agents/claude-proj.json")).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// Ingests the spool until the record's status is `status` (30 s at most).
    fn wait_status(&self, status: &str) -> serde_json::Value {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.bca(&["sandbox", "ingest"]);
            let record = self.record();
            if record["status"] == status || Instant::now() > end {
                return record;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.tmux(&["kill-server"]);
        docker(&["rm", "-f", "bca-claude-proj"]);
        docker(&["volume", "rm", "-f", &self.volume]);
        docker(&["rmi", "-f", &self.image]);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn an_isolated_agent_runs_locked_down_reports_through_the_spool_and_resumes() {
    if !docker(&["info", "--format", "{{.ServerVersion}}"]).status.success() {
        eprintln!("SKIP: Docker is not running");
        return;
    }
    let base = bca::sandbox::default_image();
    if !docker(&["image", "inspect", &base]).status.success() {
        eprintln!("SKIP: {base} is not built (bca sandbox image build)");
        return;
    }
    let root = PathBuf::from(format!("/tmp/bca-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("proj")).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let project = root.join("proj");
    let env = Env {
        socket: format!("bca-it-{}", std::process::id()),
        image: format!("bc-agents/agent-test:it-{}", std::process::id()),
        volume: bca::sandbox::home_volume(&project.to_string_lossy()),
        root: root.clone(),
    };
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sandbox");
    let built = docker(&["build", "-q", "--build-arg", &format!("BASE={base}"), "-t", &env.image, fixtures.to_str().unwrap()]);
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    run(&project, "git", &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("README"), "hi\n").unwrap();
    run(&project, "git", &["add", "README"]);
    run(&project, "git", &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-qm", "init"]);

    let out = env.bca(&["new", "claude", "--isolated", "--task", "It"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let clone = root.join("proj-wt/it-claude-proj");
    let record = env.wait_status("needs_reply");
    assert_eq!(record["status"], "needs_reply", "{record}");
    assert_eq!(record["last_message"], "Did: first task. Anything else?");
    assert_eq!(record["cwd"].as_str(), Some(clone.to_str().unwrap()));
    let session = record["session_id"].as_str().unwrap().to_string();

    // What the agent could see and do, as it wrote it from inside.
    let probe = std::fs::read_to_string(clone.join(".probe")).unwrap();
    for line in ["uid=1000 gid=1000 user=dev", "CapEff:\t0000000000000000", "CapBnd:\t0000000000000000", "NoNewPrivs:\t1", "rootfs=read-only", "tmp=writable", "sudo=none", "pid1=docker-init"] {
        assert!(probe.contains(line), "{line} not in:\n{probe}");
    }
    assert!(!probe.contains("visible="), "host paths visible:\n{probe}");
    assert!(probe.contains("workspace=.git README"), "{probe}");
    // Its transcript is on the host, where search and checkpoints read it.
    assert!(root.join(format!("home/sandbox/claude-proj/claude-projects/-workspace/{session}.jsonl")).is_file());

    // The host's own git work in the clone runs none of the traps the agent planted.
    std::fs::write(clone.join("README"), "hi\nmore\n").unwrap();
    for args in [&["git", "commit", "claude-proj", "-m", "Host commit"][..], &["git", "rebase", "claude-proj"], &["changes", "claude-proj", "--branch", "--stat"]] {
        let out = env.bca(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(!root.join("proj-wt/PWNED-hook").exists() && !root.join("proj-wt/PWNED-fsmonitor").exists(), "a planted trap ran on the host");

    // The agent exits; its container goes; Resume brings the same conversation back in a new one.
    env.tmux(&["send-keys", "-t", "claude-proj", "exit", "Enter"]);
    let record = env.wait_status("exited");
    assert_eq!(record["status"], "exited", "{record}");
    // Until the container and its docker client are gone, the pane still runs.
    let end = Instant::now() + Duration::from_secs(30);
    let out = loop {
        let out = env.bca(&["resume", "claude-proj"]);
        if out.status.success() || Instant::now() > end {
            break out;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let record = env.wait_status("idle");
    assert_eq!((record["status"].as_str(), record["session_id"].as_str()), (Some("idle"), Some(session.as_str())), "{record}");
    env.tmux(&["send-keys", "-t", "claude-proj", "second task", "Enter"]);
    let record = env.wait_status("needs_reply");
    assert_eq!(record["last_message"], "Did: second task. Anything else?");

    // Merging goes through the host repository; the clone and its container go, the branch stays.
    let out = env.bca(&["git", "commit", "claude-proj", "-m", "Probe"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = env.bca(&["git", "merge", "claude-proj"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(run(&project, "git", &["show", "main:made-inside.txt"]), "made in the container");
    assert!(!clone.exists());
    assert!(String::from_utf8_lossy(&docker(&["ps", "-a", "--filter", "name=bca-claude-proj", "-q"]).stdout).trim().is_empty());
}
