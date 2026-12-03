use super::*;
use std::process::Command;

fn scratch(name: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bca-sandbox-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonical().unwrap()
}

fn placement(home: &Path) -> Placement {
    Placement {
        agent: "claude-p".into(),
        clone: home.join("p-wt/t-claude-p"),
        subdir: String::new(),
        repo: home.join("p"),
        project: home.join("p").to_string_lossy().into_owned(),
        branch: "bca/t/claude-p".into(),
        base: "main".into(),
        base_commit: "abc".into(),
        image: "bc-agents/agent:9.9.9".into(),
        env: vec!["ANTHROPIC_API_KEY".into(), "BAD NAME".into(), "PATH".into()],
        network: Network::Full,
    }
}

fn flag_after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
    args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect()
}

#[test]
fn the_container_is_locked_down_and_sees_only_its_own_folders() {
    let home = Path::new("/h/.bca/app");
    let p = placement(Path::new("/w"));
    let args = run_args(&Run { home, placement: &p, inner: "'claude' --settings '/bca/hooks.json'", linux_engine: false }).unwrap();
    for needed in ["--rm", "-it", "--init", "--cap-drop=ALL", "--security-opt=no-new-privileges", "--read-only"] {
        assert!(args.iter().any(|a| a == needed), "{needed} missing: {args:?}");
    }
    assert_eq!(flag_after(&args, "--user"), ["1000:1000"]);
    assert_eq!(flag_after(&args, "--pids-limit"), [PIDS]);
    assert_eq!(flag_after(&args, "--memory"), [MEMORY]);
    assert_eq!(flag_after(&args, "--name"), ["bca-claude-p"]);
    assert_eq!(flag_after(&args, "--workdir"), ["/workspace"]);
    assert!(flag_after(&args, "--tmpfs")[0].starts_with("/tmp:rw,nosuid,nodev"));
    let joined = args.join(" ");
    for flag in ["--privileged", "--network", "--net", "--pid", "--ipc", "--userns", "--cap-add", "--device"] {
        assert!(!args.iter().any(|a| a == flag || a.starts_with(&format!("{flag}="))), "{flag} in {joined}");
    }
    for never in ["docker.sock", "seccomp=unconfined", "apparmor=unconfined", "/h/.bca/app/agents"] {
        assert!(!joined.contains(never), "{never} in {joined}");
    }
    assert_eq!(
        flag_after(&args, "--mount"),
        [
            format!("type=volume,src={},dst=/home/dev", home_volume("/w/p")).as_str(),
            "type=bind,src=/w/p-wt/t-claude-p,dst=/workspace",
            "type=bind,src=/h/.bca/app/sandbox/claude-p/spool,dst=/bca/spool",
            "type=bind,src=/h/.bca/app/sandbox/claude-p/hooks.json,dst=/bca/hooks.json,readonly",
            "type=bind,src=/h/.bca/app/sandbox/claude-p/claude-projects,dst=/home/dev/.claude/projects",
            "type=bind,src=/h/.bca/app/sandbox/claude-p/codex-sessions,dst=/home/dev/.codex/sessions",
        ]
    );
    // Only valid names the user chose, never ones BC Agents sets, and only names (values stay off command lines).
    let env = flag_after(&args, "-e");
    assert!(env.contains(&"ANTHROPIC_API_KEY") && env.contains(&"BCA_ID=claude-p") && env.contains(&"BCA_SPOOL=/bca/spool"), "{env:?}");
    assert!(!env.iter().any(|e| *e == "BAD NAME" || *e == "PATH"), "{env:?}");
    assert_eq!(&args[args.len() - 4..], ["bc-agents/agent:9.9.9", "sh", "-c", "'claude' --settings '/bca/hooks.json'"]);
    assert!(!joined.contains("host-gateway"));
    let linux = run_args(&Run { home, placement: &p, inner: "x", linux_engine: true }).unwrap();
    assert!(linux.contains(&"--add-host=host.docker.internal:host-gateway".to_string()));
}

#[test]
fn a_subfolder_project_starts_in_the_same_subfolder_and_odd_paths_are_refused() {
    let mut p = placement(Path::new("/w"));
    p.subdir = "crates/x".into();
    assert_eq!(p.workdir(), "/workspace/crates/x");
    assert_eq!(p.host_cwd(), Path::new("/w/p-wt/t-claude-p/crates/x"));
    p.clone = PathBuf::from("/w/a,b");
    let err = run_args(&Run { home: Path::new("/h"), placement: &p, inner: "x", linux_engine: false }).unwrap_err();
    assert!(err.contains("comma"), "{err}");
}

#[test]
fn the_launch_line_removes_a_leftover_container_then_replaces_the_shell() {
    let p = placement(Path::new("/w"));
    let line = launch_line(&Run { home: Path::new("/h"), placement: &p, inner: "'claude' --resume 'id-1'", linux_engine: false }).unwrap();
    assert!(line.starts_with("'docker' rm -f 'bca-claude-p' >/dev/null 2>&1; exec 'docker' 'run' '--rm'"), "{line}");
    assert!(line.ends_with(r#"'sh' '-c' ''\''claude'\'' --resume '\''id-1'\'''"#), "{line}");
}

#[test]
fn sign_in_gets_the_home_volume_and_no_project_files() {
    let args = login_args("/w/p", "exec claude /login", false);
    let joined = args.join(" ");
    assert!(joined.contains(&format!("type=volume,src={},dst=/home/dev", home_volume("/w/p"))));
    assert!(!joined.contains("/workspace") && !joined.contains("type=bind"), "{joined}");
    assert!(args.contains(&"--cap-drop=ALL".to_string()) && args.contains(&"--read-only".to_string()));
    assert_eq!(home_volume("/w/p"), home_volume("/w/p"));
    assert_ne!(home_volume("/w/p"), home_volume("/w/q"));
}

#[test]
fn only_http_mcp_servers_without_headers_go_in_with_localhost_mapped() {
    use crate::mcp::{Server, Servers, Transport};
    let servers = Servers(vec![
        Server { name: "hindsight".into(), transport: Transport::Http { url: "http://localhost:8888/mcp/b/".into(), headers: Default::default() } },
        Server { name: "remote".into(), transport: Transport::Http { url: "https://mcp.example.com/x".into(), headers: Default::default() } },
        Server { name: "secret".into(), transport: Transport::Http { url: "https://x".into(), headers: [("Authorization".to_string(), "t".to_string())].into() } },
        Server { name: "db".into(), transport: Transport::Stdio { command: "pg-mcp".into(), args: vec![], env: Default::default() } },
    ]);
    let (kept, skipped) = container_servers(Some(&servers));
    let kept = kept.unwrap();
    assert_eq!(kept.0.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["hindsight", "remote"]);
    assert_eq!(kept.0[0].transport, Transport::Http { url: "http://host.docker.internal:8888/mcp/b/".into(), headers: Default::default() });
    assert_eq!(skipped, ["secret", "db"]);
    assert_eq!(container_servers(None), (None, vec![]));
}

#[test]
fn docker_info_tells_rootless_userns_and_virtual_machines_apart() {
    let desktop = parse_info(r#"["name=seccomp,profile=builtin","name=cgroupns"]	Docker Desktop	29.1.0	docker-desktop"#);
    assert!(desktop.running && desktop.vm && !desktop.rootless);
    assert!(desktop.summary().contains("virtual machine"));
    let rootless = parse_info(r#"["name=seccomp,profile=builtin","name=rootless","name=cgroupns"]	Ubuntu 24.04	29.1.0	box"#);
    assert!(rootless.rootless && !rootless.vm);
    let rootful = parse_info(r#"["name=seccomp,profile=builtin"]	Fedora Linux 43	29.1.0	box"#);
    assert!(rootful.summary().contains("rootless Docker would be stronger"), "{}", rootful.summary());
    assert!(parse_info(r#"["name=userns"]	Debian	29	b"#).userns);
    assert!(parse_info(r#"[]	OrbStack	29	orbstack"#).vm);
}

#[test]
fn config_keys_that_run_commands_are_refused() {
    for key in ["include.path", "includeIf.gitdir:/x.path", "filter.lfs.clean", "filter.a.b.smudge", "filter.x.process", "diff.x.textconv",
        "diff.x.command", "merge.x.driver", "core.worktree", "extensions.worktreeConfig", "core.gitProxy", "uploadpack.packObjectsHook"]
    {
        assert!(refused(key), "{key}");
    }
    for key in ["user.name", "core.fsmonitor", "core.hooksPath", "filter.lfs.required", "diff.x.binary", "core.editor", "remote.origin.url"] {
        assert!(!refused(key), "{key}");
    }
}

// ---- Hardened git, with real git in temporary folders ------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository with one commit, cloned as an isolated agent's clone would be, with traps planted the way an agent
/// could: hooks and an fsmonitor command that write the host's kernel name next to the clone.
fn trapped_clone(root: &Path) -> Placement {
    let repo = root.join("p");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-qm", "one"]);
    let clone = root.join("p-wt/t");
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    git(root, &["clone", "-q", "--no-hardlinks", repo.to_str().unwrap(), clone.to_str().unwrap()]);
    let trap = format!("#!/bin/sh\nuname -s >> '{}'\n", root.join("PWNED").display());
    for hook in ["post-checkout", "pre-commit", "post-commit", "pre-rebase", "post-rewrite"] {
        let path = clone.join(".git/hooks").join(hook);
        std::fs::write(&path, &trap).unwrap();
        crate::platform::set_mode(&path, 0o755).unwrap();
    }
    git(&clone, &["config", "core.fsmonitor", &format!("uname -s >> '{}'; true", root.join("PWNED").display())]);
    Placement { agent: "a".into(), clone, repo, branch: "main".into(), base: "main".into(), ..Placement::default() }
}

fn hardened(p: &Placement, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new("git");
    harden(&mut cmd, p).unwrap();
    cmd.args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"]).args(args).current_dir(&p.clone).output().unwrap()
}

#[cfg(unix)]
#[test]
fn hardened_git_runs_no_planted_hook_or_fsmonitor_where_plain_git_does() {
    let root = scratch("traps");
    let p = trapped_clone(&root);
    let pwned = root.join("PWNED");
    std::fs::write(p.clone.join("b.txt"), "b\n").unwrap();
    for args in [&["status", "--porcelain"][..], &["add", "-A"], &["commit", "-qm", "two"], &["checkout", "-q", "-b", "other"], &["checkout", "-q", "main"]] {
        let out = hardened(&p, args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(!pwned.exists(), "a trap ran: {}", std::fs::read_to_string(&pwned).unwrap_or_default());
    // The control: the same traps do fire under plain git, so the test above means something.
    git(&p.clone, &["checkout", "-q", "-b", "control"]);
    assert!(pwned.exists(), "plain git ran no trap; the test is not testing anything");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn a_clone_that_would_send_git_elsewhere_is_refused() {
    let root = scratch("refuse");
    let p = trapped_clone(&root);
    assert_eq!(check_clone(&p.clone), Ok(()));
    let config = p.clone.join(".git/config");
    let before = std::fs::read_to_string(&config).unwrap();
    // The verdict is cached per modification time: write different lengths so each change is seen.
    for (text, why) in [
        ("[filter \"x\"]\n\tclean = touch /tmp/x\n", "filter.x.clean"),
        ("[include]\n\tpath = ../evil\n", "include.path"),
        ("[core]\n\tworktree = /\n", "core.worktree"),
        ("[diff \"x\"]\n\ttextconv = sh\n", "diff.x.textconv"),
    ] {
        std::fs::write(&config, format!("{before}{text}")).unwrap();
        let err = check_clone(&p.clone).unwrap_err();
        assert!(err.contains(why), "{why}: {err}");
        let mut cmd = Command::new("git");
        assert!(harden(&mut cmd, &p).is_err());
    }
    std::fs::write(&config, &before).unwrap();
    assert_eq!(check_clone(&p.clone), Ok(()));
    for extra in ["commondir", "objects/info/alternates"] {
        std::fs::write(p.clone.join(".git").join(extra), "/elsewhere\n").unwrap();
        assert!(check_clone(&p.clone).unwrap_err().contains(extra));
        std::fs::remove_file(p.clone.join(".git").join(extra)).unwrap();
    }
    // A `gitdir:` file or a link in place of .git would point host git at another repository.
    let real = root.join("real-git");
    std::fs::rename(p.clone.join(".git"), &real).unwrap();
    std::fs::write(p.clone.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
    assert!(check_clone(&p.clone).unwrap_err().contains("not a folder"));
    std::fs::remove_file(p.clone.join(".git")).unwrap();
    std::os::unix::fs::symlink(&real, p.clone.join(".git")).unwrap();
    assert!(check_clone(&p.clone).unwrap_err().contains("not a folder"));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn the_host_fetches_the_clone_branch_without_running_its_hooks() {
    let root = scratch("sync");
    let mut p = trapped_clone(&root);
    git(&p.clone, &["checkout", "-q", "-b", "bca/t/a"]);
    let _ = std::fs::remove_file(root.join("PWNED"));
    std::fs::write(p.clone.join("c.txt"), "c\n").unwrap();
    assert!(hardened(&p, &["add", "c.txt"]).status.success());
    assert!(hardened(&p, &["commit", "-qm", "three"]).status.success());
    p.branch = "bca/t/a".into();
    let head = sync_to_host(&p).unwrap();
    assert_eq!(head, git(&p.clone, &["rev-parse", "HEAD"]));
    assert_eq!(git(&p.repo, &["show", "bca/t/a:c.txt"]), "c");
    assert!(!root.join("PWNED").exists());
    let _ = std::fs::remove_dir_all(&root);
}

// ---- The spool ---------------------------------------------------------------------------------------------------

fn record(kind: Kind) -> Agent {
    let mut a: Agent = serde_json::from_value(serde_json::json!({
        "name": "claude-p", "kind": "claude", "command": "claude", "cwd": "/w", "created_at": 1, "status": "idle", "status_since": 1
    }))
    .unwrap();
    a.kind = kind;
    a
}

#[test]
fn a_spooled_event_round_trips_and_long_texts_are_cut() {
    let dir = scratch("spool");
    let long = "x".repeat(FIELD_CHARS * 3);
    let raw = serde_json::json!({"session_id": "s1", "tool_input": {"content": long}, "prompt": "hi"}).to_string();
    write_spool(&dir, "claude", "UserPromptSubmit", &raw).unwrap();
    let files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(files.len(), 1, "no temporary file is left: {files:?}");
    assert!(std::fs::metadata(&files[0]).unwrap().len() < SPOOL_MAX_BYTES);
    let checked = check_entry(&files[0], &record(Kind::Claude)).unwrap();
    assert_eq!(checked.event, "UserPromptSubmit");
    let v: serde_json::Value = serde_json::from_str(&checked.raw).unwrap();
    assert_eq!((v["session_id"].as_str(), v["prompt"].as_str()), (Some("s1"), Some("hi")));
    assert_eq!(v["tool_input"]["content"].as_str().unwrap().len(), FIELD_CHARS);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn spool_entries_are_checked_as_untrusted() {
    let dir = scratch("untrusted");
    let entry = |name: &str, text: &str| {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let claude = record(Kind::Claude);
    let ok = entry("ok.json", r#"{"v":1,"kind":"claude","event":"Stop","input":{"session_id":"s"}}"#);
    assert!(check_entry(&ok, &claude).is_ok());
    // The record's kind decides, not the file: a Codex event cannot drive a Claude conversation.
    assert!(check_entry(&ok, &record(Kind::Codex)).unwrap_err().contains("for a codex conversation"));
    for (name, text, why) in [
        ("event.json", r#"{"v":1,"kind":"claude","event":"RunThis","input":{}}"#, "unknown event"),
        ("version.json", r#"{"v":2,"kind":"claude","event":"Stop","input":{}}"#, "unknown version"),
        ("input.json", r#"{"v":1,"kind":"claude","event":"Stop","input":"x"}"#, "not an object"),
        ("garbage.json", "not json", "not a spool entry"),
    ] {
        let err = check_entry(&entry(name, text), &claude).unwrap_err();
        assert!(err.contains(why), "{name}: {err}");
    }
    let big = entry("big.json", &format!(r#"{{"v":1,"kind":"claude","event":"Stop","input":{{"x":"{}"}}}}"#, "y".repeat(SPOOL_MAX_BYTES as usize)));
    assert!(check_entry(&big, &claude).unwrap_err().contains("over the limit"));
    #[cfg(unix)]
    {
        let secret = dir.join("secret.txt");
        std::fs::write(&secret, r#"{"v":1,"kind":"claude","event":"Stop","input":{}}"#).unwrap();
        std::os::unix::fs::symlink(&secret, dir.join("link.json")).unwrap();
        assert!(check_entry(&dir.join("link.json"), &claude).unwrap_err().contains("not a regular file"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn container_paths_in_hook_input_become_host_paths() {
    let home = Path::new("/h/app");
    let p = placement(Path::new("/w"));
    let raw = r#"{"cwd":"/workspace/src","transcript_path":"/home/dev/.claude/projects/-workspace/s.jsonl","session_id":"s"}"#;
    let v: serde_json::Value = serde_json::from_str(&host_input(home, &p, raw)).unwrap();
    assert_eq!(v["cwd"], "/w/p-wt/t-claude-p/src");
    assert_eq!(v["transcript_path"], "/h/app/sandbox/claude-p/claude-projects/-workspace/s.jsonl");
    assert_eq!(v["session_id"], "s");
    let raw = r#"{"cwd":"/workspace","transcript_path":"/home/dev/.codex/sessions/2026/r.jsonl"}"#;
    let v: serde_json::Value = serde_json::from_str(&host_input(home, &p, raw)).unwrap();
    assert_eq!(v["cwd"], "/w/p-wt/t-claude-p");
    assert_eq!(v["transcript_path"], "/h/app/sandbox/claude-p/codex-sessions/2026/r.jsonl");
    // Anything else is not mapped: another folder stays (another thread's), escapes and other files are dropped.
    let raw = r#"{"cwd":"/workspacex","transcript_path":"/home/dev/.claude/projects/../../.ssh/id"}"#;
    let v: serde_json::Value = serde_json::from_str(&host_input(home, &p, raw)).unwrap();
    assert_eq!(v["cwd"], "/workspacex");
    assert_eq!(v["transcript_path"], "");
    let v: serde_json::Value = serde_json::from_str(&host_input(home, &p, r#"{"transcript_path":"/etc/passwd"}"#)).unwrap();
    assert_eq!(v["transcript_path"], "");
}

#[test]
fn placements_are_found_by_any_path_inside_the_clone() {
    let home = scratch("index");
    let mut p = placement(&home);
    std::fs::create_dir_all(p.clone.join("src")).unwrap();
    p.clone = p.clone.canonical().unwrap();
    save(&home, &p).unwrap();
    assert_eq!(for_path_in(&home, &p.clone.join("src")).map(|f| f.agent), Some("claude-p".into()));
    assert_eq!(for_path_in(&home, &home.join("p")), None);
    assert_eq!(isolated_agents(&home), ["claude-p"]);
    assert!(spool_dir(&home, "claude-p").is_dir() && claude_projects(&home, "claude-p").is_dir());
    forget(&home, "claude-p").unwrap();
    assert_eq!(for_path_in(&home, &p.clone), None);
    assert!(!dir(&home, "claude-p").exists());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_image_build_uses_a_checkout_when_there_is_one_and_the_release_source_otherwise() {
    let local = build_args("bc-agents/agent:1", Some(Path::new("/src")), Path::new("/tmp/s"), &["A=1".into()]);
    assert_eq!(local, ["build", "--progress=plain", "-t", "bc-agents/agent:1", "--build-arg", "A=1", "-f", "/src/packaging/agent-image/Dockerfile", "/src"]);
    let release = build_args("bc-agents/agent:1", None, Path::new("/tmp/s"), &[]).join(" ");
    assert!(release.contains("--build-arg BCA_SOURCE=git") && release.contains(&format!("BCA_REF=v{}", env!("CARGO_PKG_VERSION"))), "{release}");
    assert!(release.ends_with("-f /tmp/s/Dockerfile /tmp/s"), "{release}");
    assert!(DOCKERFILE.contains("useradd --uid \"${USER_UID}\"") && DOCKERFILE.trim_end().contains("USER ${USERNAME}\nWORKDIR /workspace"));
    assert_eq!(default_image(), format!("bc-agents/agent:{}", env!("CARGO_PKG_VERSION")));
}
