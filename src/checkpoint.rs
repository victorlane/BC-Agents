//! Checkpoints: what a conversation needs to continue on another machine. Saved on this machine while it runs;
//! other BC Agents that joined this machine copy the newest one while it is online, so it is still there when this
//! machine goes away. Only a person starts a resume (`restore`).
//!
//! A checkpoint is a folder `<BCA_HOME>/checkpoints/<agent>/` with:
//! - `meta.json`: the agent (kind, session, model), its project (git remote), branch and commits ([`Meta`]).
//! - `repo.bundle`: a git bundle of one commit holding the working tree as it is, tracked and untracked files
//!   alike, built with a temporary index so the person's checkout, index and stash are never touched. Ignored files
//!   and usual secret files are left out. It is relative to the commit the branch's upstream has (the receiving
//!   machine fetches that), else it holds the whole history.
//! - `transcript.jsonl`: the agent's conversation (Claude: `~/.claude/projects/<dir>/<session>.jsonl`; Codex: its
//!   rollout file under `~/.codex/sessions`).

use crate::agent::{Agent, Kind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;

type Res<T> = Result<T, String>;

/// Paths a checkpoint never takes, beside what git ignores.
const SECRETS: [&str; 6] = [":(exclude,glob)**/.env", ":(exclude,glob)**/.env.*", ":(exclude,glob)**/*.pem", ":(exclude,glob)**/*.key", ":(exclude,glob)**/id_rsa*", ":(exclude,glob)**/id_ed25519*"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub agent: String,
    pub kind: Kind,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Where the agent worked on this machine.
    pub cwd: String,
    /// The repository's `origin`, as the receiving machine finds or clones it.
    pub origin: Option<String>,
    pub branch: Option<String>,
    /// The commit the checkout was on.
    pub head: String,
    /// The checkpoint commit: `head` plus the working tree.
    pub commit: String,
    /// The commit the bundle needs on the receiving side; `None` when it holds the whole history.
    pub base: Option<String>,
    /// Seconds since the Unix epoch.
    pub created: u64,
}

pub(crate) fn git(cwd: &Path, args: &[&str], index: Option<&Path>) -> Res<String> {
    let mut command = crate::sandbox::git_command(cwd)?;
    command.args(["--no-optional-locks", "-c", "core.hooksPath=/dev/null"]).args(args).current_dir(cwd).stdin(Stdio::null());
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let out = command.output().map_err(|e| format!("Could not start git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The folder Claude Code keeps a project's conversations in: the project path with every character that is not
/// a letter or digit turned into `-`.
pub fn claude_project_dir(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Where `agent`'s conversation is on this machine.
fn transcript(user_home: &Path, kind: Kind, cwd: &str, session: &str) -> Option<PathBuf> {
    match kind {
        Kind::Claude => Some(user_home.join(".claude/projects").join(claude_project_dir(cwd)).join(format!("{session}.jsonl"))).filter(|p| p.is_file()),
        Kind::Codex => find_file(&user_home.join(".codex/sessions"), &|name| name.ends_with(&format!("{session}.jsonl"))),
        _ => None,
    }
}

fn find_file(dir: &Path, wanted: &dyn Fn(&str) -> bool) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut found = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found = found.or_else(|| find_file(&path, wanted));
        } else if path.file_name().and_then(|n| n.to_str()).is_some_and(wanted) {
            return Some(path);
        }
    }
    found
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The folder of every checkpoint under `home`.
pub fn root(home: &Path) -> PathBuf {
    home.join("checkpoints")
}

/// The folder of `agent`'s checkpoint under `home`.
pub fn dir(home: &Path, agent: &str) -> PathBuf {
    root(home).join(agent)
}

/// Saves a checkpoint of `agent` under `home`, replacing its last one. `user_home` holds the agents' own folders.
pub fn save(home: &Path, user_home: &Path, agent: &Agent) -> Res<Meta> {
    let cwd = Path::new(&agent.cwd);
    let root = PathBuf::from(git(cwd, &["rev-parse", "--show-toplevel"], None)?);
    let head = git(&root, &["rev-parse", "HEAD"], None)?;
    let tree = working_tree(home, &root)?;
    let commit = commit_tree(&root, &tree, Some(&head), &format!("BC Agents checkpoint of {}", agent.name))?;
    // Kept from garbage collection, and named for the bundle.
    let reference = format!("refs/bca/checkpoints/{}", agent.name);
    git(&root, &["update-ref", &reference, &commit], None)?;
    let base = git(&root, &["merge-base", "HEAD", "@{upstream}"], None).ok();
    let target = dir(home, &agent.name);
    let staging = tempdir(home, &agent.name)?;
    let bundle = staging.join("repo.bundle");
    let mut args = vec!["bundle".to_string(), "create".into(), bundle.display().to_string(), reference.clone()];
    if let Some(base) = &base {
        args.push(format!("^{base}"));
    }
    git(&root, &args.iter().map(String::as_str).collect::<Vec<_>>(), None)?;
    if let Some(source) = agent.session_id.as_deref().and_then(|s| crate::sandbox::transcript(home, agent, s).or_else(|| transcript(user_home, agent.kind, &agent.cwd, s))) {
        std::fs::copy(source, staging.join("transcript.jsonl")).map_err(|e| e.to_string())?;
    }
    let meta = Meta {
        agent: agent.name.clone(),
        kind: agent.kind,
        session_id: agent.session_id.clone(),
        model: agent.model.clone(),
        effort: agent.effort.clone(),
        cwd: root.display().to_string(),
        origin: git(&root, &["remote", "get-url", "origin"], None).ok(),
        branch: git(&root, &["symbolic-ref", "--short", "HEAD"], None).ok(),
        head,
        commit,
        base,
        created: now(),
    };
    std::fs::write(staging.join("meta.json"), serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    // Swapped in whole, so a reader never sees half of one.
    let _ = std::fs::remove_dir_all(&target);
    std::fs::create_dir_all(target.parent().unwrap_or(home)).map_err(|e| e.to_string())?;
    std::fs::rename(&staging, &target).map_err(|e| e.to_string())?;
    Ok(meta)
}

/// The tree of the working tree of the repository at `root` as it is, tracked and untracked files alike (ignored
/// files and [`SECRETS`] left out), written with a temporary index under `home` so the checkout, its index and
/// stash are never touched. Checkpoints and turn snapshots (`changes`) both take it.
pub(crate) fn working_tree(home: &Path, root: &Path) -> Res<String> {
    let scratch = tempdir(home, "index")?;
    let index = scratch.join("index");
    let tree = (|| {
        if git(root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], None).is_ok() {
            git(root, &["read-tree", "HEAD"], Some(&index))?;
        }
        let mut add = vec!["add", "-A", "--", "."];
        add.extend(SECRETS);
        git(root, &add, Some(&index))?;
        git(root, &["write-tree"], Some(&index))
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    tree
}

/// A commit of `tree` on `parent` (none: a root commit) by BC Agents, which no branch points at.
pub(crate) fn commit_tree(root: &Path, tree: &str, parent: Option<&str>, message: &str) -> Res<String> {
    let mut args = vec!["-c", "user.name=BC Agents", "-c", "user.email=bca@localhost", "commit-tree", tree, "-m", message];
    if let Some(parent) = parent {
        args.extend(["-p", parent]);
    }
    git(root, &args, None)
}

fn tempdir(home: &Path, name: &str) -> Res<PathBuf> {
    // Unique within this process too: the app takes working trees on several threads at once.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = home.join("checkpoints/.staging").join(format!("{name}-{}-{}-{seq}", std::process::id(), now()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Seconds between checkpoints of one agent: a turn ending sooner after the last one does not take another.
pub(crate) const MIN_GAP: u64 = 120;

/// Whether `agent` is due a checkpoint: none yet, or the last one is older than [`MIN_GAP`].
pub fn due(home: &Path, agent: &str) -> bool {
    std::fs::read(dir(home, agent).join("meta.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Meta>(&bytes).ok())
        .is_none_or(|meta| now().saturating_sub(meta.created) >= MIN_GAP)
}

/// Takes a checkpoint of `agent` in a process of its own, so the hook that asks returns at once.
pub fn spawn_save(agent: &str) {
    spawn_bca(&["checkpoint", "save", agent]);
}

/// The `bca` that [`spawn_bca`] runs when this process is not `bca` itself: the desktop app applying an isolated
/// agent's spooled hook events (`sandbox::ingest`).
static BCA_PROGRAM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Sets the program [`spawn_bca`] runs (once; later calls change nothing).
pub fn set_bca_program(path: PathBuf) {
    let _ = BCA_PROGRAM.set(path);
}

/// Runs `bca args` in a process of its own, detached from the caller (a hook that must return at once).
pub(crate) fn spawn_bca(args: &[&str]) {
    let Some(exe) = BCA_PROGRAM.get().cloned().or_else(|| std::env::current_exe().ok()) else { return };
    let mut command = crate::platform::command(exe);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::platform::own_process_group(&mut command);
    if let Ok(mut child) = command.spawn() {
        // Reaped by whoever waits; a hook process exits first and leaves it to the system.
        std::thread::spawn(move || child.wait());
    }
}

/// `bca checkpoint save NAME`: saves a checkpoint of the agent NAME (the hook runs this when a turn ends).
/// `bca checkpoint restore DIR CHECKOUT`: restores the checkpoint in DIR into CHECKOUT and prints the folder and
/// session to resume.
pub fn run(args: &[String]) -> Res<()> {
    match args {
        [cmd, name] if cmd == "save" => {
            let agent = crate::agent::load(name)?.ok_or_else(|| format!("No agent named {name}"))?;
            let meta = save(&crate::agent::bca_home(), &crate::platform::home_dir(), &agent)?;
            println!("{}", serde_json::to_string(&meta).map_err(|e| e.to_string())?);
            Ok(())
        }
        [cmd, checkpoint, checkout] if cmd == "restore" => {
            let restored = restore(Path::new(checkpoint), Path::new(checkout), &crate::platform::home_dir())?;
            println!("{}", serde_json::json!({"cwd": restored.cwd, "session_id": restored.session_id}));
            Ok(())
        }
        _ => Err("Usage: bca checkpoint save NAME | bca checkpoint restore DIR CHECKOUT".into()),
    }
}

/// What a restore made: the folder to start the agent in, and the session to resume there.
#[derive(Debug, PartialEq, Eq)]
pub struct Restored {
    pub cwd: PathBuf,
    pub session_id: Option<String>,
}

/// Restores the checkpoint in `checkpoint` (a folder as `save` writes it) into `checkout`, a clone of the same
/// repository on this machine: a new worktree on branch `bca/resumed/<agent>` beside it, with the files as they
/// were (changes not committed, as the agent left them), and the conversation put where the agent looks for it.
pub fn restore(checkpoint: &Path, checkout: &Path, user_home: &Path) -> Res<Restored> {
    let meta: Meta = serde_json::from_slice(&std::fs::read(checkpoint.join("meta.json")).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let bundle = checkpoint.join("repo.bundle");
    if meta.base.is_some() {
        // The bundle needs the upstream commit it was made against.
        let _ = git(checkout, &["fetch", "--quiet", "origin"], None);
    }
    let fetched = format!("refs/bca/resumed/{}", meta.agent);
    git(checkout, &["fetch", "--quiet", &bundle.display().to_string(), &format!("refs/bca/checkpoints/{}:{fetched}", meta.agent)], None)?;
    let name = checkout.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
    let cwd = checkout.with_file_name(format!("{name}-{}", meta.agent));
    if cwd.exists() {
        return Err(format!("{} already exists; move it away to resume here again.", cwd.display()));
    }
    let branch = format!("bca/resumed/{}", meta.agent);
    git(checkout, &["worktree", "add", "--quiet", "-B", &branch, &cwd.display().to_string(), &meta.commit], None)?;
    // The checkpoint commit holds the agent's uncommitted work: back to its parent, keeping the files.
    git(&cwd, &["reset", "--quiet", "--mixed", &meta.head], None)?;
    let transcript = checkpoint.join("transcript.jsonl");
    if let (Some(session), true) = (&meta.session_id, transcript.is_file()) {
        let text = std::fs::read_to_string(&transcript).map_err(|e| e.to_string())?;
        let moved = text.replace(&meta.cwd, &cwd.display().to_string());
        let target = match meta.kind {
            Kind::Claude => user_home.join(".claude/projects").join(claude_project_dir(&cwd.display().to_string())).join(format!("{session}.jsonl")),
            Kind::Codex => user_home.join(".codex/sessions/bca-resumed").join(format!("rollout-{session}.jsonl")),
            _ => return Ok(Restored { cwd, session_id: None }),
        };
        std::fs::create_dir_all(target.parent().unwrap_or(user_home)).map_err(|e| e.to_string())?;
        std::fs::write(&target, moved).map_err(|e| e.to_string())?;
    }
    Ok(Restored { cwd, session_id: meta.session_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-checkpoint-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::platform::canonicalize(&dir).unwrap()
    }

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn agent(name: &str, cwd: &Path, session: &str) -> Agent {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": "claude", "command": "claude", "cwd": cwd.display().to_string(),
            "created_at": 1, "status": "idle", "status_since": 1, "session_id": session,
        }))
        .unwrap()
    }

    #[test]
    fn claude_names_project_folders_by_their_path() {
        assert_eq!(claude_project_dir("/Users/v/code/BC-Agents"), "-Users-v-code-BC-Agents");
        assert_eq!(claude_project_dir("/private/tmp/claude-501/-Users-v/a.b_c"), "-private-tmp-claude-501--Users-v-a-b-c");
    }

    #[test]
    fn a_conversation_moves_to_another_checkout_with_its_work() {
        let root = temp("move");
        let (origin, here, there, home, user_a, user_b) =
            (root.join("origin.git"), root.join("mac/proj"), root.join("pc/proj"), root.join("bca"), root.join("user-a"), root.join("user-b"));
        std::fs::create_dir_all(&origin).unwrap();
        run(&origin, &["init", "-q", "--bare"]);
        std::fs::create_dir_all(&here).unwrap();
        run(&here, &["init", "-q", "-b", "main"]);
        std::fs::write(here.join("lib.rs"), "fn a() {}\n").unwrap();
        run(&here, &["add", "."]);
        run(&here, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]);
        run(&here, &["remote", "add", "origin", origin.to_str().unwrap()]);
        run(&here, &["push", "-q", "-u", "origin", "main"]);
        // The agent's work: a tracked change, a new file, a staged change, and a secret.
        std::fs::write(here.join("lib.rs"), "fn a() { b() }\n").unwrap();
        std::fs::write(here.join("new.rs"), "fn b() {}\n").unwrap();
        std::fs::write(here.join(".env"), "TOKEN=secret\n").unwrap();
        run(&here, &["add", "new.rs"]);
        let status_before = run(&here, &["status", "--porcelain"]);
        let session = "11111111-2222-3333-4444-555555555555";
        let conversation = user_a.join(".claude/projects").join(claude_project_dir(here.to_str().unwrap()));
        std::fs::create_dir_all(&conversation).unwrap();
        std::fs::write(conversation.join(format!("{session}.jsonl")), format!("{{\"cwd\":\"{}\",\"text\":\"hi\"}}\n", here.display())).unwrap();

        let meta = save(&home, &user_a, &agent("claude-proj", &here, session)).unwrap();
        assert_eq!(run(&here, &["status", "--porcelain"]), status_before, "the checkout, its index and stash are untouched");
        assert_eq!(meta.base.as_deref(), Some(meta.head.as_str()), "relative to what origin has");
        assert_eq!(meta.branch.as_deref(), Some("main"));

        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        run(there.parent().unwrap(), &["clone", "-q", origin.to_str().unwrap(), "proj"]);
        let restored = restore(&dir(&home, "claude-proj"), &there, &user_b).unwrap();
        assert_eq!(restored.cwd, root.join("pc/proj-claude-proj"));
        assert_eq!(std::fs::read_to_string(restored.cwd.join("lib.rs")).unwrap(), "fn a() { b() }\n");
        assert_eq!(std::fs::read_to_string(restored.cwd.join("new.rs")).unwrap(), "fn b() {}\n");
        assert!(!restored.cwd.join(".env").exists(), "secrets stay behind");
        assert_eq!(run(&restored.cwd, &["rev-parse", "HEAD"]), meta.head, "the work is uncommitted on the same commit");
        let moved = user_b.join(".claude/projects").join(claude_project_dir(restored.cwd.to_str().unwrap())).join(format!("{session}.jsonl"));
        let text = std::fs::read_to_string(moved).unwrap();
        assert!(text.contains(restored.cwd.to_str().unwrap()) && !text.contains(&format!("\"{}\"", here.display())), "{text}");
        assert!(restore(&dir(&home, "claude-proj"), &there, &user_b).is_err(), "never over an earlier resume");
    }

    #[test]
    fn a_checkpoint_is_due_once_the_last_is_two_minutes_old() {
        let root = temp("due");
        let home = root.join("bca");
        assert!(due(&home, "a"), "none yet");
        let mut meta = Meta {
            agent: "a".into(), kind: Kind::Claude, session_id: None, model: None, effort: None, cwd: "/p".into(),
            origin: None, branch: None, head: "h".into(), commit: "c".into(), base: None, created: now(),
        };
        std::fs::create_dir_all(dir(&home, "a")).unwrap();
        std::fs::write(dir(&home, "a").join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        assert!(!due(&home, "a"), "just taken");
        meta.created -= MIN_GAP;
        std::fs::write(dir(&home, "a").join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        assert!(due(&home, "a"));
    }

    #[test]
    fn without_an_upstream_the_bundle_holds_the_history() {
        let root = temp("full");
        let (here, home) = (root.join("proj"), root.join("bca"));
        std::fs::create_dir_all(&here).unwrap();
        run(&here, &["init", "-q", "-b", "main"]);
        std::fs::write(here.join("a"), "a").unwrap();
        run(&here, &["add", "."]);
        run(&here, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]);
        let meta = save(&home, &root, &agent("codex-proj", &here, "s")).unwrap();
        assert_eq!(meta.base, None);
        assert!(dir(&home, "codex-proj").join("repo.bundle").is_file());
        assert!(!dir(&home, "codex-proj").join("transcript.jsonl").exists(), "no conversation file: none copied");
    }
}
