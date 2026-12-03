//! Isolated mode: an agent runs in a locked-down, unprivileged Docker container that sees only a clone of its
//! project (docs/ISOLATION.md).
//!
//! - **Where it works.** Not a worktree of the host repository (its `.git` would point into the host's, where the
//!   agent could plant hooks or config that run on the host), but a standalone clone (`git clone --no-hardlinks`) at
//!   the path an own worktree would get, bind-mounted read-write at `/workspace`. Its record on the host
//!   ([`Placement`], `<home>/sandbox/<agent>/sandbox.json`) and its task note live outside the clone, where the agent
//!   cannot reach them.
//! - **Git on the host.** Every git command BC Agents runs in such a clone goes through [`git_command`]: the clone is
//!   checked first ([`check_clone`]), then git runs with its directories pinned, hooks, fsmonitor, editors, pagers,
//!   credential helpers and signing switched off, and no system config.
//! - **The container.** `docker run` as uid 1000 with no capabilities, no new privileges, a read-only root, a pids
//!   and memory limit, never privileged, never the docker socket, never the host network ([`run_args`]).
//! - **Hooks.** The agent's hooks call the image's own `bca`, which (with `BCA_SPOOL` set) writes each event as a
//!   file into a per-agent spool folder; the app takes them in with [`ingest`], treating them as untrusted.
//! - **Transcripts.** Claude's projects folder and Codex's sessions folder inside the container are host folders
//!   under `<home>/sandbox/<agent>/`, so search, checkpoints and the Changes tab read them on the host.

use crate::agent::{self, Agent, Kind, Res};
use crate::platform::Canonical;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Where an agent runs. `Host` is how agents always ran; a read-only-host mode (the agent sees the host's files
/// but cannot change them) is meant to sit between the two later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sandbox {
    /// On this computer, as the user.
    #[default]
    Host,
    /// In a Docker container that sees only its own clone of the project.
    Isolated,
}

impl Sandbox {
    pub fn is_host(&self) -> bool {
        *self == Sandbox::Host
    }

    /// The choice as the app shows it.
    pub fn label(self) -> &'static str {
        match self {
            Sandbox::Host => "This computer",
            Sandbox::Isolated => "Isolated (Docker)",
        }
    }
}

/// What the container may reach on the network. Only `Full` exists for now: agents need their model's API. A
/// "model API only" mode is planned; the field is kept on every placement so it can be added without a migration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    #[default]
    Full,
}

pub const IMAGE_REPO: &str = "bc-agents/agent";
/// The Dockerfile `bca sandbox image build` uses when there is no checkout to build from.
pub const DOCKERFILE: &str = include_str!("../packaging/agent-image/Dockerfile");
/// The `bca` inside the image, which the hooks call.
pub const CONTAINER_BCA: &str = "/usr/local/bin/bca";
pub const SPOOL_MOUNT: &str = "/bca/spool";
/// Claude's hooks file inside the container (read-only).
pub const HOOKS_MOUNT: &str = "/bca/hooks.json";
pub const WORKSPACE: &str = "/workspace";
pub const CONTAINER_HOME: &str = "/home/dev";
/// The repository the image's build clones when there is no local checkout.
pub const SOURCE_REPO: &str = "https://github.com/victorlane/BC-Agents";

/// The agent image: `BCA_SANDBOX_IMAGE` when set (a registry image later, or a test image), else
/// `bc-agents/agent:<this bca's version>`.
pub fn image() -> String {
    std::env::var("BCA_SANDBOX_IMAGE").ok().filter(|i| !i.trim().is_empty()).unwrap_or_else(default_image)
}

pub fn default_image() -> String {
    format!("{IMAGE_REPO}:{}", env!("CARGO_PKG_VERSION"))
}

/// The docker CLI: `BCA_DOCKER` when set (tests), else `docker` on PATH.
pub fn docker_program() -> String {
    std::env::var("BCA_DOCKER").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "docker".into())
}

/// `bca-<agent>`: agent names are already safe container names (letters, digits, `._-`, no leading `.` or `-`).
pub fn container_name(agent: &str) -> String {
    format!("bca-{agent}")
}

/// A short stable hash of `text` (hex), for volume names.
fn short_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// The named volume mounted at `/home/dev` for every isolated agent of `project`: their sign-in and settings.
pub fn home_volume(project: &str) -> String {
    format!("bca-agent-home-{}", short_hash(project))
}

// ---- The host-side record of an isolated agent ------------------------------------------------------------------

/// An isolated agent's clone and container, kept on the host where the agent cannot change it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    pub agent: String,
    /// The clone's top folder on the host (mounted at `/workspace`).
    pub clone: PathBuf,
    /// The project's subfolder in the repository (`""` at the top); the agent starts there.
    pub subdir: String,
    /// The host repository's top folder, which merges and pushes go through.
    pub repo: PathBuf,
    /// The project folder, which names the home volume.
    pub project: String,
    pub branch: String,
    /// The host branch the clone was made from (or the commit, from a detached HEAD); rebase and merge go back to it.
    pub base: String,
    pub base_commit: String,
    pub image: String,
    /// Environment variables the user chose to pass in (their values come from the app's environment).
    pub env: Vec<String>,
    pub network: Network,
}

impl Placement {
    pub fn container(&self) -> String {
        container_name(&self.agent)
    }

    /// Where the agent works inside the container.
    pub fn workdir(&self) -> String {
        if self.subdir.is_empty() { WORKSPACE.to_string() } else { format!("{WORKSPACE}/{}", self.subdir) }
    }

    /// The host folder the agent's record names (`Agent::cwd`).
    pub fn host_cwd(&self) -> PathBuf {
        if self.subdir.is_empty() { self.clone.clone() } else { self.clone.join(&self.subdir) }
    }
}

pub fn root(home: &Path) -> PathBuf {
    home.join("sandbox")
}

/// `<home>/sandbox/<agent>`: its placement, task note, hooks file, spool and transcript folders.
pub fn dir(home: &Path, agent: &str) -> PathBuf {
    root(home).join(agent)
}

pub fn spool_dir(home: &Path, agent: &str) -> PathBuf {
    dir(home, agent).join("spool")
}

pub fn claude_projects(home: &Path, agent: &str) -> PathBuf {
    dir(home, agent).join("claude-projects")
}

pub fn codex_sessions(home: &Path, agent: &str) -> PathBuf {
    dir(home, agent).join("codex-sessions")
}

pub fn hooks_file(home: &Path, agent: &str) -> PathBuf {
    dir(home, agent).join("hooks.json")
}

/// The isolated agent's task note (what `workspace` keeps in a worktree's git dir).
pub fn note_file(home: &Path, agent: &str) -> PathBuf {
    dir(home, agent).join("bca-task.json")
}

fn index_file(home: &Path) -> PathBuf {
    root(home).join("index.json")
}

/// `agent`'s placement under `home`; `None` for an agent that runs on the host.
pub fn load(home: &Path, agent: &str) -> Option<Placement> {
    if !agent::is_safe_name(agent) {
        return None;
    }
    let text = std::fs::read_to_string(dir(home, agent).join("sandbox.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether `agent` runs isolated (in the current home).
pub fn is_isolated(agent: &str) -> bool {
    load(&agent::bca_home(), agent).is_some()
}

fn read_index(home: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(index_file(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write_index(home: &Path, index: &BTreeMap<String, String>) -> Res<()> {
    let text = serde_json::to_string_pretty(index).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&index_file(home), &text)
}

/// Serializes changes to the index within this process; separate processes only add distinct agents.
static INDEX_LOCK: Mutex<()> = Mutex::new(());

/// Saves `p` and lists its clone in the index the git helper looks paths up in.
pub fn save(home: &Path, p: &Placement) -> Res<()> {
    agent::check_name(&p.agent)?;
    let folder = dir(home, &p.agent);
    for sub in [folder.clone(), spool_dir(home, &p.agent), claude_projects(home, &p.agent), codex_sessions(home, &p.agent)] {
        std::fs::create_dir_all(&sub).map_err(|e| format!("Could not create {}: {e}", sub.display()))?;
    }
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&folder.join("sandbox.json"), &text)?;
    let _held = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut index = read_index(home);
    index.insert(p.clone.to_string_lossy().into_owned(), p.agent.clone());
    write_index(home, &index)
}

/// Forgets `agent`'s placement (its clone is removed separately, see [`remove_clone`]).
pub fn forget(home: &Path, agent: &str) -> Res<()> {
    if !agent::is_safe_name(agent) {
        return Ok(());
    }
    {
        let _held = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut index = read_index(home);
        let before = index.len();
        index.retain(|_, a| a != agent);
        if index.len() != before {
            write_index(home, &index)?;
        }
    }
    let folder = dir(home, agent);
    match std::fs::remove_dir_all(&folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not remove {}: {e}", folder.display())),
        _ => Ok(()),
    }
}

/// Every isolated agent's name under `home` (from the index, read again only when it changed).
pub fn isolated_agents(home: &Path) -> Vec<String> {
    cached_index(home).into_values().collect()
}

/// The index, cached by its modification time and length: git commands ask for every call.
fn cached_index(home: &Path) -> BTreeMap<String, String> {
    type Cache = Option<(PathBuf, Option<(SystemTime, u64)>, BTreeMap<String, String>)>;
    static CACHE: Mutex<Cache> = Mutex::new(None);
    let path = index_file(home);
    let stamp = std::fs::metadata(&path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, s, index)) = cache.as_ref()
        && *p == path
        && *s == stamp
    {
        return index.clone();
    }
    let index = read_index(home);
    *cache = Some((path, stamp, index.clone()));
    index
}

/// The placement whose clone holds `path` (in the current home), if any.
pub fn for_path(path: &Path) -> Option<Placement> {
    for_path_in(&agent::bca_home(), path)
}

pub fn for_path_in(home: &Path, path: &Path) -> Option<Placement> {
    let index = cached_index(home);
    if index.is_empty() {
        return None;
    }
    let canonical = path.canonical().ok();
    let candidates = [Some(path.to_path_buf()), canonical];
    index.iter().find_map(|(clone, agent)| {
        let clone = Path::new(clone);
        candidates.iter().flatten().any(|p| p.starts_with(clone)).then(|| load(home, agent)).flatten()
    })
}

// ---- Git on the host, in a clone the agent can write -----------------------------------------------------------

/// Settings given on git's command line (they win over every config file) for each command in an isolated clone:
/// nothing the clone's config names may run on the host.
pub const HARDENED: [&str; 34] = [
    "-c", "core.hooksPath=/dev/null",
    "-c", "core.fsmonitor=false",
    "-c", "protocol.file.allow=never",
    "-c", "core.pager=cat",
    "-c", "core.editor=false",
    "-c", "sequence.editor=false",
    "-c", "core.sshCommand=false",
    "-c", "core.askPass=",
    "-c", "credential.helper=",
    "-c", "commit.gpgSign=false",
    "-c", "tag.gpgSign=false",
    "-c", "diff.external=",
    "-c", "core.alternateRefsCommand=",
    "-c", "safe.bareRepository=explicit",
    "-c", "submodule.recurse=false",
    "-c", "fetch.recurseSubmodules=false",
    "-c", "core.untrackedCache=false",
];

/// Config keys (lowercase, `*` one name part) a clone's `.git/config` may not hold: each would make git run a
/// command, read more config, or work in another folder, and none can be switched off from the command line
/// without knowing its name.
const REFUSED_KEYS: [&str; 12] = [
    "include.", "includeif.", "filter.*.clean", "filter.*.smudge", "filter.*.process", "diff.*.textconv",
    "diff.*.command", "merge.*.driver", "core.worktree", "extensions.worktreeconfig", "core.gitproxy",
    "uploadpack.packobjectshook",
];

fn refused(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    REFUSED_KEYS.iter().any(|pattern| match pattern.split_once(".*.") {
        Some((section, name)) => key.starts_with(&format!("{section}.")) && key.rsplit('.').next() == Some(name) && key.matches('.').count() >= 2,
        None if pattern.ends_with('.') => key.starts_with(pattern),
        None => key == *pattern,
    })
}

/// Why git must not run in the clone at `clone`, or `Ok`. Its `.git` must be a real folder (a link or a `gitdir:`
/// file would send host git elsewhere), with no `commondir` or object alternates (another repository's objects), no
/// links where git writes, and a config that names nothing git would run ([`REFUSED_KEYS`]). The config verdict is
/// kept per clone until the file changes.
pub fn check_clone(clone: &Path) -> Res<()> {
    let git_dir = clone.join(".git");
    let refuse = |why: &str| Err(format!("BC Agents will not run git in the isolated clone {}: {why}. Discard the conversation or repair the clone by hand.", clone.display()));
    match git_dir.symlink_metadata() {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return refuse(".git is not a folder"),
        Err(e) => return Err(format!("{} is unusable: {e}", git_dir.display())),
    }
    for extra in ["commondir", "objects/info/alternates", "objects/info/http-alternates", "config.worktree"] {
        if git_dir.join(extra).symlink_metadata().is_ok() {
            return refuse(&format!(".git/{extra} exists"));
        }
    }
    for part in ["objects", "refs", "config", "HEAD", "index", "info", "hooks", "logs", "packed-refs"] {
        if git_dir.join(part).symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            return refuse(&format!(".git/{part} is a link"));
        }
    }
    let config = git_dir.join("config");
    let stamp = std::fs::metadata(&config).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    type Seen = BTreeMap<PathBuf, (Option<(SystemTime, u64)>, Result<(), String>)>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    if let Some((s, verdict)) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().get(&config)
        && *s == stamp
    {
        return verdict.clone().or_else(|why| refuse(&why));
    }
    let verdict = config_verdict(&config);
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(config, (stamp, verdict.clone()));
    verdict.or_else(|why| refuse(&why))
}

/// Reads the clone's config file alone with git (parsing never runs anything), includes not followed.
fn config_verdict(config: &Path) -> Result<(), String> {
    if !config.exists() {
        return Ok(());
    }
    let mut cmd = crate::platform::command("git");
    cmd.args(["config", "--no-includes", "--name-only", "--list", "--file"])
        .arg(config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device())
        .env_remove("GIT_CONFIG_PARAMETERS")
        .stdin(Stdio::null());
    let limits = crate::subprocess::Limits { timeout: Duration::from_secs(15), max_bytes: 1 << 20, own_group: true };
    let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| format!("git config could not start: {e}"))?;
    if !out.status.is_some_and(|s| s.success()) {
        return Err(".git/config cannot be read".into());
    }
    match String::from_utf8_lossy(&out.stdout).lines().find(|k| refused(k)) {
        Some(key) => Err(format!(".git/config sets {key}")),
        None => Ok(()),
    }
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// Makes `cmd` (a `git` command with no arguments yet) safe to run in `p`'s clone: the clone checked, the git and
/// work folders pinned, [`HARDENED`] first, no system config, no replace refs, no prompts.
pub fn harden(cmd: &mut Command, p: &Placement) -> Res<()> {
    check_clone(&p.clone)?;
    cmd.args(HARDENED)
        .env("GIT_DIR", p.clone.join(".git"))
        .env("GIT_WORK_TREE", &p.clone)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE");
    Ok(())
}

/// `git` for running in `cwd`: hardened ([`harden`]) when `cwd` is in an isolated clone, plain otherwise. Every
/// git command BC Agents runs in an agent's folder starts here.
pub fn git_command(cwd: &Path) -> Res<Command> {
    let mut cmd = crate::platform::command("git");
    if let Some(p) = for_path(cwd) {
        harden(&mut cmd, &p)?;
    }
    Ok(cmd)
}

/// `git <args>` in the clone of `p` (hardened), with `extra` settings first; its trimmed output.
fn clone_git(p: &Placement, extra: &[&str], args: &[&str]) -> Res<String> {
    let mut cmd = crate::platform::command("git");
    harden(&mut cmd, p)?;
    cmd.args(extra).args(args).current_dir(&p.clone);
    run_git(cmd, args)
}

/// `git <args>` in a trusted folder of the host (the user's repository).
fn host_git(dir: &Path, args: &[&str]) -> Res<String> {
    let mut cmd = crate::platform::command("git");
    cmd.args(["-c", "core.hooksPath=/dev/null"]).args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_REPLACE_OBJECTS", "1");
    run_git(cmd, args)
}

fn run_git(mut cmd: Command, args: &[&str]) -> Res<String> {
    cmd.stdin(Stdio::null());
    let limits = crate::subprocess::Limits { timeout: Duration::from_secs(600), max_bytes: 8 << 20, own_group: true };
    let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| format!("Could not start git: {e}"))?;
    let what = args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or("");
    if out.timed_out() {
        return Err(format!("git {what} took too long and was stopped"));
    }
    if !out.status.is_some_and(|s| s.success()) {
        return Err(format!("git {what}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// ---- Making and removing the clone -------------------------------------------------------------------------------

/// Makes `agent`'s clone of the Git project at `project`, on a new branch named like an own worktree's, and saves
/// its placement and task note. `Ok(None)` when `project` is not in a Git repository with a commit.
pub fn place(home: &Path, project: &Path, task: Option<&str>, agent: &str) -> Res<Option<Placement>> {
    let Ok(top) = host_git(project, &["rev-parse", "--show-toplevel"]) else { return Ok(None) };
    let top = PathBuf::from(top);
    let Ok(base_commit) = host_git(&top, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]) else { return Ok(None) };
    let prefix = host_git(project, &["rev-parse", "--show-prefix"])?.trim_end_matches('/').to_string();
    let current = host_git(&top, &["branch", "--show-current"]).unwrap_or_default();
    let base = if current.is_empty() { base_commit.clone() } else { current };
    let (clone, branch) = crate::branch::free_slot(&top, task, agent)?;
    let clone_str = clone.to_str().ok_or("The clone path is not UTF-8")?;
    let top_str = top.to_str().ok_or("The repository path is not UTF-8")?;
    if clone_str.contains([',', '"']) {
        return Err(format!("Isolated mode cannot mount a folder whose path has a comma or quote: {clone_str}"));
    }
    std::fs::create_dir_all(clone.parent().unwrap_or(&clone)).map_err(|e| e.to_string())?;
    host_git(&top, &["clone", "-q", "--no-hardlinks", "--no-checkout", "--no-recurse-submodules", "--", top_str, clone_str])?;
    let made = (|| {
        let p = Placement {
            agent: agent.to_string(),
            clone: clone.clone(),
            subdir: prefix.clone(),
            repo: top.clone(),
            project: project.to_string_lossy().into_owned(),
            branch: branch.clone(),
            base: base.clone(),
            base_commit: base_commit.clone(),
            image: image(),
            env: Vec::new(),
            network: Network::Full,
        };
        // Fresh from the host repository, so still trusted; hardened anyway.
        clone_git(&p, &[], &["checkout", "-q", "-b", &branch, &base_commit])?;
        clone_git(&p, &[], &["update-ref", "refs/bca/base", &base_commit])?;
        // The container cannot reach the host path; pushes go through the host repository.
        clone_git(&p, &[], &["remote", "remove", "origin"])?;
        for key in ["user.name", "user.email"] {
            if let Ok(value) = host_git(&top, &["config", "--get", key]) {
                clone_git(&p, &[], &["config", key, &value])?;
            }
        }
        save(home, &p)?;
        let goal = task.map(str::trim).filter(|t| !t.is_empty()).map_or_else(|| format!("Work of {agent}"), str::to_string);
        let scope = vec![if prefix.is_empty() { ".".to_string() } else { prefix.clone() }];
        let mut note = crate::workspace::new_task(goal, scope, base_commit.clone(), top.to_string_lossy().into_owned());
        note.base_branch = base.clone();
        crate::workspace::save_note_file(&note_file(home, agent), &note)?;
        Ok(p)
    })();
    match made {
        Ok(p) => Ok(Some(p)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&clone);
            let _ = forget(home, agent);
            Err(e)
        }
    }
}

/// Removes `p`'s clone folder and its placement (its branch in the host repository, if fetched, stays).
pub fn remove_clone(home: &Path, p: &Placement) -> Res<()> {
    stop_container(&p.agent);
    if p.clone.exists() {
        std::fs::remove_dir_all(&p.clone).map_err(|e| format!("Could not remove {}: {e}", p.clone.display()))?;
    }
    forget(home, &p.agent)
}

/// Brings the clone's branch into the host repository as `refs/heads/<branch>`: fetched by the host repository
/// (whose own config is trusted) from the checked clone; no hooks run on either side.
pub fn sync_to_host(p: &Placement) -> Res<String> {
    check_clone(&p.clone)?;
    let clone = p.clone.to_str().ok_or("The clone path is not UTF-8")?;
    let spec = format!("+refs/heads/{0}:refs/heads/{0}", p.branch);
    let mut cmd = crate::platform::command("git");
    cmd.args(["-c", "core.hooksPath=/dev/null", "-c", "protocol.file.allow=always", "-c", "fetch.recurseSubmodules=false"])
        .args(["fetch", "-q", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--", clone, &spec])
        .current_dir(&p.repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    run_git(cmd, &["fetch"])?;
    host_git(&p.repo, &["rev-parse", "--verify", &format!("refs/heads/{}^{{commit}}", p.branch)])
}

/// Brings the host's current base into the clone as `refs/bca/base` (fetched by the hardened clone from the host
/// repository), for a rebase.
pub fn refresh_base(p: &Placement) -> Res<String> {
    let repo = p.repo.to_str().ok_or("The repository path is not UTF-8")?;
    let source = if p.base == p.base_commit { p.base_commit.clone() } else { format!("refs/heads/{}", p.base) };
    clone_git(p, &["-c", "protocol.file.allow=always"], &["fetch", "-q", "--no-tags", "--no-write-fetch-head", "--", repo, &format!("+{source}:refs/bca/base")])?;
    clone_git(p, &[], &["rev-parse", "--verify", "refs/bca/base^{commit}"])
}

// ---- Docker -------------------------------------------------------------------------------------------------------

/// What `docker info` says about the engine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DockerState {
    /// The docker CLI was found.
    pub installed: bool,
    /// The engine answered.
    pub running: bool,
    /// Rootless Docker (Linux): the engine itself runs as the user.
    pub rootless: bool,
    /// User namespace remapping is on.
    pub userns: bool,
    /// Docker Desktop, OrbStack, Colima…: the engine runs in a virtual machine.
    pub vm: bool,
    pub version: String,
    pub os: String,
    /// The engine's own error, or how to install Docker.
    pub problem: Option<String>,
}

impl DockerState {
    /// One line for the Setup Checklist and `bca sandbox status`.
    pub fn summary(&self) -> String {
        if let Some(problem) = &self.problem {
            return problem.clone();
        }
        let isolation = if self.vm {
            "the engine runs in a virtual machine, an extra boundary"
        } else if self.rootless {
            "rootless"
        } else if self.userns {
            "user namespaces remapped"
        } else {
            "rootful: rootless Docker would be stronger (docs/ISOLATION.md)"
        };
        format!("Docker {} on {}; {isolation}", self.version, self.os)
    }
}

/// How to get Docker on this system.
pub fn install_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Docker is not installed. Install Docker Desktop (https://docs.docker.com/desktop/setup/install/mac-install/), OrbStack or Colima; any of them gives the docker command."
    } else if cfg!(windows) {
        "Docker is not installed. Install Docker Desktop with the WSL 2 backend (https://docs.docker.com/desktop/setup/install/windows-install/)."
    } else {
        "Docker is not installed. Rootless Docker is preferred: curl -fsSL https://get.docker.com/rootless | sh (see https://docs.docker.com/engine/security/rootless/), or your distribution's docker package."
    }
}

fn docker(args: &[&str], timeout: Duration) -> std::io::Result<crate::subprocess::Captured> {
    let mut cmd = crate::platform::command(docker_program());
    cmd.args(args).stdin(Stdio::null());
    crate::subprocess::run(&mut cmd, &crate::subprocess::Limits { timeout, max_bytes: 1 << 20, own_group: true })
}

/// Asks the engine (`docker info`, 15 s at most). Blocking.
pub fn docker_state() -> DockerState {
    let format = "{{json .SecurityOptions}}\t{{.OperatingSystem}}\t{{.ServerVersion}}\t{{.Name}}";
    let out = match docker(&["info", "--format", format], Duration::from_secs(15)) {
        Ok(out) => out,
        Err(_) => return DockerState { problem: Some(install_hint().into()), ..DockerState::default() },
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.timed_out() {
        return DockerState { installed: true, problem: Some("Docker did not answer within 15 s; is it starting?".into()), ..DockerState::default() };
    }
    if !out.status.is_some_and(|s| s.success()) || stdout.trim().is_empty() || stdout.contains("<no value>") {
        let why = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("no answer").trim().to_string();
        return DockerState { installed: true, problem: Some(format!("Docker is installed but not running ({why}). Start Docker Desktop, OrbStack or Colima, or the docker service.")), ..DockerState::default() };
    }
    parse_info(&stdout)
}

fn parse_info(line: &str) -> DockerState {
    let mut parts = line.trim().splitn(4, '\t');
    let (security, os, version, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let lower = format!("{os} {name}").to_lowercase();
    DockerState {
        installed: true,
        running: true,
        rootless: security.contains("rootless"),
        userns: security.contains("name=userns"),
        vm: ["docker desktop", "orbstack", "colima", "rancher", "lima"].iter().any(|v| lower.contains(v)),
        version: version.to_string(),
        os: os.to_string(),
        problem: None,
    }
}

/// Whether the agent image `tag` is present locally, and its size in bytes. Blocking.
pub fn image_present(tag: &str) -> Option<u64> {
    let out = docker(&["image", "inspect", "--format", "{{.Size}}", tag], Duration::from_secs(15)).ok()?;
    out.status.is_some_and(|s| s.success()).then(|| String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0))
}

/// A BC Agents checkout to build the image's `bca` from: `BCA_SOURCE_DIR`, else the folder this binary was built
/// from when it is still there.
pub fn source_dir() -> Option<PathBuf> {
    let from_env = std::env::var_os("BCA_SOURCE_DIR").filter(|d| !d.is_empty()).map(PathBuf::from);
    let built = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    [from_env, built].into_iter().flatten().find(|d| d.join("packaging/agent-image/Dockerfile").is_file() && d.join("src/sandbox.rs").is_file())
}

/// The `docker build` that makes the agent image: from `source` (a checkout) when given, else from the embedded
/// Dockerfile, cloning BC Agents' source at this version's tag. `extra` are more `--build-arg`s.
pub fn build_args(tag: &str, source: Option<&Path>, scratch: &Path, extra: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["build", "--progress=plain", "-t", tag].map(String::from).to_vec();
    for a in extra {
        args.extend(["--build-arg".to_string(), a.clone()]);
    }
    match source {
        Some(dir) => {
            args.extend(["-f".to_string(), dir.join("packaging/agent-image/Dockerfile").to_string_lossy().into_owned()]);
            args.push(dir.to_string_lossy().into_owned());
        }
        None => {
            args.extend([
                "--build-arg".to_string(),
                "BCA_SOURCE=git".to_string(),
                "--build-arg".to_string(),
                format!("BCA_REF=v{}", env!("CARGO_PKG_VERSION")),
                "-f".to_string(),
                scratch.join("Dockerfile").to_string_lossy().into_owned(),
            ]);
            args.push(scratch.to_string_lossy().into_owned());
        }
    }
    args
}

/// Builds the agent image, passing each output line to `progress`. Blocking (minutes the first time).
pub fn build_image(tag: &str, extra: &[String], mut progress: impl FnMut(&str)) -> Res<()> {
    let state = docker_state();
    if let Some(problem) = state.problem {
        return Err(problem);
    }
    let source = source_dir();
    let scratch = std::env::temp_dir().join(format!("bca-image-{}", std::process::id()));
    if source.is_none() {
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        std::fs::write(scratch.join("Dockerfile"), DOCKERFILE).map_err(|e| e.to_string())?;
    }
    let args = build_args(tag, source.as_deref(), &scratch, extra);
    progress(&format!("docker {}", args.join(" ")));
    let mut cmd = Command::new(docker_program());
    cmd.args(&args).env("DOCKER_BUILDKIT", "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::platform::hide_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start docker: {e}"))?;
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let tx2 = tx.clone();
    let out = child.stdout.take();
    let readers = [
        std::thread::spawn(move || lines(out, tx)),
        std::thread::spawn(move || lines(stderr, tx2)),
    ];
    let mut tail: Vec<String> = Vec::new();
    for line in rx {
        progress(&line);
        tail.push(line);
        if tail.len() > 20 {
            tail.remove(0);
        }
    }
    for r in readers {
        let _ = r.join();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&scratch);
    if status.success() { Ok(()) } else { Err(format!("docker build failed:\n{}", tail.join("\n"))) }
}

fn lines(stream: Option<impl std::io::Read>, tx: std::sync::mpsc::Sender<String>) {
    use std::io::BufRead;
    let Some(stream) = stream else { return };
    for line in std::io::BufReader::new(stream).lines().map_while(Result::ok) {
        if tx.send(line).is_err() {
            return;
        }
    }
}

/// Ends `agent`'s container if one is there (`docker rm -f`, quietly; nothing when Docker is not running). Blocking.
pub fn stop_container(agent: &str) {
    let _ = docker(&["rm", "-f", &container_name(agent)], Duration::from_secs(20));
}

/// [`stop_container`] without waiting for it: when a conversation's pane ends, its docker client goes but the
/// container would carry on. The removal runs on as a process of its own.
pub fn stop_container_later(agent: &str) {
    let mut cmd = crate::platform::command(docker_program());
    cmd.args(["rm", "-f", &container_name(agent)]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// What one container run needs besides the placement.
pub struct Run<'a> {
    pub home: &'a Path,
    pub placement: &'a Placement,
    /// The command line run inside (`sh -c`).
    pub inner: &'a str,
    /// The engine runs on Linux directly: `host.docker.internal` must be added by hand.
    pub linux_engine: bool,
}

/// Memory ceiling per agent container.
pub const MEMORY: &str = "8g";
pub const PIDS: &str = "4096";

/// The `docker run` arguments (after `docker`) for an isolated agent: an interactive TTY, uid 1000, no
/// capabilities, no new privileges, a read-only root with a private `/tmp`, limits, the clone at `/workspace`, the
/// project's home volume, the spool and transcript folders, and nothing else of the host.
pub fn run_args(run: &Run) -> Res<Vec<String>> {
    let p = run.placement;
    let home = run.home;
    let mount = |kind: &str, src: &Path, dst: &str, readonly: bool| -> Res<String> {
        let src = src.to_str().ok_or_else(|| format!("{} is not UTF-8", src.display()))?;
        if src.contains([',', '"', '\n']) {
            return Err(format!("Isolated mode cannot mount a folder whose path has a comma or quote: {src}"));
        }
        Ok(format!("type={kind},src={src},dst={dst}{}", if readonly { ",readonly" } else { "" }))
    };
    let mut args: Vec<String> = [
        "run", "--rm", "-it", "--init",
        "--name", &p.container(),
        "--hostname", "bca-sandbox",
        "--label", &format!("bc-agents.agent={}", p.agent),
        "--user", "1000:1000",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit", PIDS,
        "--memory", MEMORY,
        "--read-only",
        "--tmpfs", "/tmp:rw,nosuid,nodev,size=1g",
        "--workdir", &p.workdir(),
        "-e", &format!("BCA_ID={}", p.agent),
        "-e", &format!("BCA_SPOOL={SPOOL_MOUNT}"),
        "-e", &format!("HOME={CONTAINER_HOME}"),
        "-e", "TERM=xterm-256color",
        "--mount", &format!("type=volume,src={},dst={CONTAINER_HOME}", home_volume(&p.project)),
    ]
    .map(String::from)
    .to_vec();
    for (kind, src, dst, ro) in [
        ("bind", p.clone.clone(), WORKSPACE.to_string(), false),
        ("bind", spool_dir(home, &p.agent), SPOOL_MOUNT.to_string(), false),
        ("bind", hooks_file(home, &p.agent), HOOKS_MOUNT.to_string(), true),
        ("bind", claude_projects(home, &p.agent), format!("{CONTAINER_HOME}/.claude/projects"), false),
        ("bind", codex_sessions(home, &p.agent), format!("{CONTAINER_HOME}/.codex/sessions"), false),
    ] {
        args.extend(["--mount".to_string(), mount(kind, &src, &dst, ro)?]);
    }
    if run.linux_engine {
        args.push("--add-host=host.docker.internal:host-gateway".into());
    }
    for name in &p.env {
        if is_env_name(name) {
            // Only the name: docker takes the value from its own environment, so it is not on a command line.
            args.extend(["-e".to_string(), name.clone()]);
        }
    }
    args.extend([p.image.clone(), "sh".into(), "-c".into(), run.inner.to_string()]);
    Ok(args)
}

fn is_env_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(name, "BCA_ID" | "BCA_SPOOL" | "HOME" | "PATH" | "TERM")
}

/// The pane's launch line: any container left from an earlier run is removed, then `docker run` replaces the shell.
pub fn launch_line(run: &Run) -> Res<String> {
    let docker = crate::launch::sh_quote(&docker_program());
    let words: Vec<String> = run_args(run)?.iter().map(|a| crate::launch::sh_quote(a)).collect();
    Ok(format!("{docker} rm -f {} >/dev/null 2>&1; exec {docker} {}", crate::launch::sh_quote(&run.placement.container()), words.join(" ")))
}

/// Whether the engine runs Linux containers on this host's own kernel (no VM): Linux without Docker Desktop. Asked
/// once per process (only on Linux), since a launch can run where Docker should not be waited for.
pub fn linux_engine() -> bool {
    static ANSWER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(target_os = "linux") && *ANSWER.get_or_init(|| !docker_state().vm)
}

/// The MCP servers an isolated agent gets: HTTP servers without headers (headers may carry credentials, which stay
/// on the host), with `localhost` turned into `host.docker.internal`. Programs started over stdio would have to
/// exist in the image, so they are left out; their names come back second.
pub fn container_servers(servers: Option<&crate::mcp::Servers>) -> (Option<crate::mcp::Servers>, Vec<String>) {
    use crate::mcp::{Server, Servers, Transport};
    let Some(servers) = servers else { return (None, Vec::new()) };
    let mut kept = Servers::default();
    let mut skipped = Vec::new();
    for s in &servers.0 {
        match &s.transport {
            Transport::Http { url, headers } if headers.is_empty() => {
                let url = ["localhost", "127.0.0.1", "[::1]"].iter().fold(url.clone(), |u, h| {
                    u.replacen(&format!("://{h}:"), "://host.docker.internal:", 1).replacen(&format!("://{h}/"), "://host.docker.internal/", 1)
                });
                kept.push(Server { name: s.name.clone(), transport: Transport::Http { url, headers: Default::default() } });
            }
            _ => skipped.push(s.name.clone()),
        }
    }
    ((!kept.0.is_empty()).then_some(kept), skipped)
}

/// Kinds that run in the image: Claude and Codex (installed there), a shell (`terminal`), and plain commands that
/// happen to exist in it. Others write their hook setup into host files the container cannot see.
pub fn supports(kind: Kind) -> bool {
    matches!(kind, Kind::Claude | Kind::Codex | Kind::Other)
}

/// Writes the hooks file the container reads (Claude's events, calling the image's `bca`).
pub fn write_hooks(home: &Path, agent: &str) -> Res<()> {
    let json = crate::launch::claude_hooks_json(CONTAINER_BCA);
    let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&hooks_file(home, agent), &text)
}

/// The launch line for `record` in its container, `inner` built with [`CONTAINER_BCA`] and [`HOOKS_MOUNT`].
pub fn wrap(home: &Path, p: &Placement, inner: &str) -> Res<String> {
    write_hooks(home, &p.agent)?;
    launch_line(&Run { home, placement: p, inner, linux_engine: linux_engine() })
}

/// An isolated agent's transcript on the host: Claude's under its mounted projects folder, Codex's under its
/// mounted sessions folder. `None` for a host agent.
pub fn transcript(home: &Path, record: &Agent, session: &str) -> Option<PathBuf> {
    let p = load(home, &record.name)?;
    match record.kind {
        Kind::Claude => Some(claude_projects(home, &p.agent).join(crate::checkpoint::claude_project_dir(&p.workdir())).join(format!("{session}.jsonl"))).filter(|f| f.is_file()),
        Kind::Codex => find_named(&codex_sessions(home, &p.agent), &format!("{session}.jsonl"), 6),
        _ => None,
    }
}

/// Any isolated agent's transcript of `session` (search, which knows only the kind and the session).
pub fn find_transcript(home: &Path, kind: &str, session: &str) -> Option<PathBuf> {
    if session.is_empty() || session.contains(['/', '\\']) || session.contains("..") {
        return None;
    }
    isolated_agents(home).iter().find_map(|agent| match kind {
        "claude" => std::fs::read_dir(claude_projects(home, agent)).ok()?.flatten().map(|e| e.path().join(format!("{session}.jsonl"))).find(|p| p.is_file()),
        "codex" => find_named(&codex_sessions(home, agent), &format!("{session}.jsonl"), 6),
        _ => None,
    })
}

fn find_named(dir: &Path, suffix: &str, depth: u32) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if let Some(found) = find_named(&path, suffix, depth - 1) {
                return Some(found);
            }
        } else if kind.is_file() && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(suffix)) {
            return Some(path);
        }
    }
    None
}

// ---- The hook spool ------------------------------------------------------------------------------------------------

/// Largest spool file the host reads; larger ones are dropped.
pub const SPOOL_MAX_BYTES: u64 = 256 * 1024;
/// Most files taken from one agent's spool per pass (the rest wait for the next).
const SPOOL_BATCH: usize = 200;
/// Longest text kept per string field when the container writes an event.
const FIELD_CHARS: usize = 8 * 1024;

/// One hook event as the container's `bca` writes it.
#[derive(Debug, Serialize, Deserialize)]
struct Spooled {
    v: u32,
    kind: String,
    event: String,
    /// The hook's JSON input, shortened.
    input: serde_json::Value,
}

/// In the container (`BCA_SPOOL` set): writes the event into the spool folder instead of touching any record. Long
/// texts are cut so an event stays well under [`SPOOL_MAX_BYTES`].
pub fn write_spool(dir: &Path, kind: &str, event: &str, raw: &str) -> Res<()> {
    let mut input: serde_json::Value = serde_json::from_str(raw).unwrap_or(serde_json::Value::Null);
    shorten(&mut input, 0);
    let entry = Spooled { v: 1, kind: kind.to_string(), event: event.to_string(), input };
    let text = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let name = format!("{nanos:020}-{}", std::process::id());
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, text).map_err(|e| format!("Could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(format!("{name}.json"))).map_err(|e| e.to_string())
}

fn shorten(value: &mut serde_json::Value, depth: u32) {
    match value {
        serde_json::Value::String(s) if s.chars().count() > FIELD_CHARS => *s = s.chars().take(FIELD_CHARS).collect(),
        serde_json::Value::Array(items) => {
            items.truncate(64);
            items.iter_mut().for_each(|v| shorten(v, depth + 1));
        }
        serde_json::Value::Object(map) if depth > 6 => map.clear(),
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| shorten(v, depth + 1)),
        _ => {}
    }
}

/// Events a spool may carry: those BC Agents' hooks are set up for.
const EVENTS: [&str; 11] = [
    "SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "PermissionResult", "PostToolUse", "Stop",
    "StopFailure", "Interrupt", "SessionEnd", "PreInvocation",
];

/// One checked spool entry: the event to apply to `agent`, whose name comes from the folder, never the file.
#[derive(Debug, PartialEq)]
pub struct Checked {
    pub event: String,
    pub raw: String,
}

/// Reads and checks one spool file of `record`: a regular file under the size limit, version 1, an event BC
/// Agents hooks, the record's own kind. Anything else is an error (the file is dropped either way).
pub fn check_entry(path: &Path, record: &Agent) -> Res<Checked> {
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.file_type().is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > SPOOL_MAX_BYTES {
        return Err(format!("{} bytes, over the limit", meta.len()));
    }
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path).and_then(|f| f.take(SPOOL_MAX_BYTES + 1).read_to_string(&mut text)).map_err(|e| e.to_string())?;
    let entry: Spooled = serde_json::from_str(&text).map_err(|e| format!("not a spool entry: {e}"))?;
    if entry.v != 1 {
        return Err(format!("unknown version {}", entry.v));
    }
    if !EVENTS.contains(&entry.event.as_str()) {
        return Err(format!("unknown event {:?}", entry.event.chars().take(40).collect::<String>()));
    }
    if entry.kind != record.kind.as_str() {
        return Err(format!("a {:?} event for a {} conversation", entry.kind.chars().take(20).collect::<String>(), record.kind.as_str()));
    }
    if !entry.input.is_object() {
        return Err("the input is not an object".into());
    }
    Ok(Checked { event: entry.event, raw: entry.input.to_string() })
}

/// The hook input's paths, from inside the container to the host: `cwd` under `/workspace` to the clone (any other
/// folder is left as it is, and then counts as another thread's, see `hook::foreign_thread`); `transcript_path`
/// under the mounted transcript folders to their host folders, and dropped otherwise. A path with `..` is never
/// mapped.
pub fn host_input(home: &Path, p: &Placement, raw: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(raw) else { return raw.to_string() };
    let under = |path: &str, prefix: &str| -> Option<String> {
        let rest = path.strip_prefix(prefix).filter(|r| r.is_empty() || r.starts_with('/'))?;
        (!rest.split('/').any(|part| part == "..")).then(|| rest.trim_start_matches('/').to_string())
    };
    if let Some(cwd) = v.get("cwd").and_then(|c| c.as_str()).map(str::to_string)
        && let Some(rest) = under(&cwd, WORKSPACE)
    {
        let host = if rest.is_empty() { p.clone.clone() } else { p.clone.join(rest) };
        v["cwd"] = serde_json::Value::String(host.to_string_lossy().into_owned());
    }
    if let Some(path) = v.get("transcript_path").and_then(|c| c.as_str()).map(str::to_string) {
        let claude = format!("{CONTAINER_HOME}/.claude/projects");
        let codex = format!("{CONTAINER_HOME}/.codex/sessions");
        let host = under(&path, &claude)
            .map(|rest| claude_projects(home, &p.agent).join(rest))
            .or_else(|| under(&path, &codex).map(|rest| codex_sessions(home, &p.agent).join(rest)));
        v["transcript_path"] = serde_json::Value::String(host.map(|h| h.to_string_lossy().into_owned()).unwrap_or_default());
    }
    v.to_string()
}

/// Takes in every isolated agent's spooled hook events under `home`, oldest first, applying each as a host
/// `bca hook` would, and deletes them. Entries of agents without a record, of the wrong kind or malformed are
/// dropped and noted in `hook-errors.log`. Returns how many were applied.
pub fn ingest(home: &Path) -> usize {
    let Ok(folders) = std::fs::read_dir(root(home)) else { return 0 };
    let mut applied = 0;
    for folder in folders.flatten() {
        let Some(name) = folder.file_name().to_str().map(str::to_string) else { continue };
        if !agent::is_safe_name(&name) || load(home, &name).is_none() {
            continue;
        }
        applied += ingest_agent(home, &name);
    }
    applied
}

fn ingest_agent(home: &Path, name: &str) -> usize {
    let spool = spool_dir(home, name);
    let Ok(entries) = std::fs::read_dir(&spool) else { return 0 };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".json") && !n.starts_with('.')))
        .collect();
    files.sort();
    let Some(placement) = load(home, name) else { return 0 };
    let mut applied = 0;
    for path in files.into_iter().take(SPOOL_BATCH) {
        let outcome = agent::load(name).and_then(|record| {
            let record = record.ok_or("no conversation of that name")?;
            let checked = check_entry(&path, &record)?;
            crate::hook::apply_spooled(name, record.kind.as_str(), &checked.event, &host_input(home, &placement, &checked.raw))
        });
        match outcome {
            Ok(()) => applied += 1,
            Err(e) => crate::hook::log_spool_error(name, &e),
        }
        let _ = std::fs::remove_file(&path);
    }
    applied
}

/// Runs [`ingest`] every 300 ms on a thread of its own (the app; `bca sandbox ingest --watch`).
pub fn spawn_ingest(home: PathBuf) {
    std::thread::spawn(move || {
        loop {
            ingest(&home);
            std::thread::sleep(Duration::from_millis(300));
        }
    });
}

// ---- bca sandbox ----------------------------------------------------------------------------------------------------

pub const USAGE: &str = "bca sandbox — Isolated mode: agents in a locked-down Docker container (docs/ISOLATION.md)

usage:
  bca sandbox status                 Docker (installed, running, rootless), the agent image, isolated conversations
  bca sandbox image status           whether the agent image bc-agents/agent:<version> is built
  bca sandbox image build [--build-arg K=V]...
                                     build it with docker build (from this checkout, else from the release source)
  bca sandbox shell <conversation>   a shell as dev in the conversation's running container (or a new one beside it)
  bca sandbox env <conversation> [NAME... | --none]
                                     pass these environment variables (an API key) into its container from its
                                     next start; only the names are kept, the values come from the app's environment
  bca sandbox login <project folder> [claude|codex]
                                     sign the agent in, inside a container with the project's home volume
  bca sandbox ingest [--watch]       apply spooled hook events now (the app does this by itself)

Start one with bca new <agent> --isolated, or pick Run in: Isolated (Docker) in New Task.";

pub fn run_cli(args: &[String]) -> Res<()> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["help" | "-h" | "--help"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["status", rest @ ..] => status_cli(rest.contains(&"--json")),
        ["image", "status"] | ["image"] => {
            let tag = image();
            match image_present(&tag) {
                Some(size) => println!("{tag}: built ({} MB)", size / 1_000_000),
                None => println!("{tag}: not built; run bca sandbox image build"),
            }
            Ok(())
        }
        ["image", "build", rest @ ..] => {
            let mut extra = Vec::new();
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match *a {
                    "--build-arg" => extra.push(it.next().ok_or("--build-arg needs KEY=VALUE")?.to_string()),
                    other => return Err(format!("bca sandbox image build does not know {other:?}")),
                }
            }
            let tag = image();
            build_image(&tag, &extra, |line| println!("{line}"))?;
            println!("Built {tag}.");
            Ok(())
        }
        ["shell", name] => shell(name),
        ["env", name, names @ ..] => set_env(name, names),
        ["login", dir, rest @ ..] => login(Path::new(dir), rest.first().copied().unwrap_or("claude")),
        ["ingest"] => {
            println!("{} event(s) applied.", ingest(&agent::bca_home()));
            Ok(())
        }
        ["ingest", "--watch"] => loop {
            ingest(&agent::bca_home());
            std::thread::sleep(Duration::from_millis(300));
        },
        _ => Err(format!("Unknown bca sandbox command.\n{USAGE}")),
    }
}

fn status_cli(json: bool) -> Res<()> {
    let state = docker_state();
    let tag = image();
    let built = state.running.then(|| image_present(&tag)).flatten();
    let home = agent::bca_home();
    let agents: Vec<Placement> = isolated_agents(&home).iter().filter_map(|a| load(&home, a)).collect();
    if json {
        let v = serde_json::json!({"docker": state, "image": tag, "image_built": built.is_some(), "agents": agents});
        println!("{}", serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?);
        return Ok(());
    }
    println!("Docker: {}", state.summary());
    println!("Image:  {tag} {}", match built { Some(size) => format!("built ({} MB)", size / 1_000_000), None => "not built (bca sandbox image build)".into() });
    for p in &agents {
        println!("{}  container {}  clone {}  branch {}", p.agent, p.container(), p.clone.display(), p.branch);
    }
    if agents.is_empty() {
        println!("No isolated conversations.");
    }
    Ok(())
}

/// Chooses the environment variables passed into `name`'s container from its next start (none: shows them). Only
/// names are stored and passed; Docker takes each value from the environment the app runs in.
fn set_env(name: &str, names: &[&str]) -> Res<()> {
    agent::check_name(name)?;
    let home = agent::bca_home();
    let mut p = load(&home, name).ok_or_else(|| format!("{name} is not an isolated conversation"))?;
    if names.is_empty() {
        println!("{}", if p.env.is_empty() { "No variables are passed in.".to_string() } else { p.env.join(" ") });
        return Ok(());
    }
    if let Some(bad) = names.iter().find(|n| !is_env_name(n) && **n != "--none") {
        return Err(format!("{bad:?} is not a variable name BC Agents passes in"));
    }
    p.env = names.iter().filter(|n| **n != "--none").map(|n| n.to_string()).collect();
    save(&home, &p)?;
    println!("{name} gets {} from its next start.", if p.env.is_empty() { "no variables".to_string() } else { p.env.join(", ") });
    Ok(())
}

/// The arguments of a `docker run` beside `p`'s agent: the same mounts and limits, running `inner`.
fn side_run(p: &Placement, inner: &str) -> Res<Vec<String>> {
    let home = agent::bca_home();
    write_hooks(&home, &p.agent)?;
    let mut args = run_args(&Run { home: &home, placement: p, inner, linux_engine: linux_engine() })?;
    if let Some(i) = args.iter().position(|a| a == "--name") {
        args[i + 1] = format!("{}-shell", p.container());
    }
    Ok(args)
}

fn exec_interactive(args: &[String]) -> Res<()> {
    let status = Command::new(docker_program()).args(args).status().map_err(|e| format!("Could not start docker: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("docker exited with {status}")) }
}

/// A debug shell as `dev`: in the running container, else in a new one with the same mounts.
fn shell(name: &str) -> Res<()> {
    agent::check_name(name)?;
    let home = agent::bca_home();
    let p = load(&home, name).ok_or_else(|| format!("{name} is not an isolated conversation"))?;
    let running = docker(&["inspect", "--format", "{{.State.Running}}", &p.container()], Duration::from_secs(15))
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "true");
    if running {
        return exec_interactive(&["exec".into(), "-it".into(), "-u".into(), "1000:1000".into(), p.container(), "bash".into(), "-l".into()]);
    }
    exec_interactive(&side_run(&p, "exec bash -l")?)
}

/// Signs `kind` in, inside a container with `project`'s home volume (where the sign-in is kept for every isolated
/// agent of the project). Claude prints a URL and asks for the code; Codex uses its device login.
fn login(project: &Path, kind: &str) -> Res<()> {
    let project = project.canonical().map_err(|e| format!("{}: {e}", project.display()))?;
    let inner = match kind {
        "claude" => "exec claude /login",
        "codex" => "exec codex login --device-auth",
        other => return Err(format!("Sign-in is for claude or codex, not {other:?}")),
    };
    exec_interactive(&login_args(&project.to_string_lossy(), inner, linux_engine()))
}

/// `docker run` for signing in: the project's home volume, the same hardening, no project files at all.
pub fn login_args(project: &str, inner: &str, linux_engine: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "run", "--rm", "-it", "--init", "--user", "1000:1000", "--cap-drop=ALL", "--security-opt=no-new-privileges",
        "--pids-limit", PIDS, "--memory", MEMORY, "--read-only", "--tmpfs", "/tmp:rw,nosuid,nodev,size=1g",
        "-e", "TERM=xterm-256color", "-e", &format!("HOME={CONTAINER_HOME}"),
        "--mount", &format!("type=volume,src={},dst={CONTAINER_HOME}", home_volume(project)),
    ]
    .map(String::from)
    .to_vec();
    if linux_engine {
        args.push("--add-host=host.docker.internal:host-gateway".into());
    }
    args.extend([image(), "sh".into(), "-c".into(), inner.into()]);
    args
}

/// The sign-in command line for a terminal tab (the app's Sign In).
pub fn login_line(project: &str, kind: &str) -> String {
    let inner = if kind == "codex" { "exec codex login --device-auth" } else { "exec claude /login" };
    let docker = crate::launch::sh_quote(&docker_program());
    let words: Vec<String> = login_args(project, inner, linux_engine()).iter().map(|a| crate::launch::sh_quote(a)).collect();
    format!("exec {docker} {}", words.join(" "))
}

#[cfg(test)]
mod tests;
