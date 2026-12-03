//! Agent files: `<BCA_HOME>/agents/<name>.json`, written atomically; naming rules.

use crate::status::Status;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Res<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Claude,
    Codex,
    /// Tencent's CodeBuddy Code CLI: Claude Code's flags and hook events, so it is driven the same way.
    CodeBuddy,
    /// Moonshot's Kimi Code CLI (`kimi`; agents from the old `kimi-cli` start it too): hooks come only from its config file.
    Kimi,
    Antigravity,
    StepFun,
    Qwen,
    /// opencode (`opencode-ai`): status through a plugin named in `OPENCODE_CONFIG_CONTENT`, the user's config untouched.
    OpenCode,
    /// Pi (`@mariozechner/pi-coding-agent`): the user's own `pi`, with BC Agents' status extension added by `--extension`.
    Pi,
    Other,
}

impl Kind {
    /// The kind of the row in `agents_spec::AGENTS` that lists `command`; anything else is a plain command.
    pub fn of_command(command: &str) -> Kind {
        crate::agents_spec::of_command(command).map_or(Kind::Other, |spec| spec.kind)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::CodeBuddy => "codebuddy",
            Kind::Kimi => "kimi",
            Kind::Antigravity => "antigravity",
            Kind::StepFun => "stepfun",
            Kind::Qwen => "qwen",
            Kind::OpenCode => "opencode",
            Kind::Pi => "pi",
            Kind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    pub name: String,
    pub kind: Kind,
    pub command: String,
    pub cwd: String,
    pub created_at: u64,
    pub status: Status,
    pub status_since: u64,
    pub window_id: Option<String>,
    pub pane_id: Option<String>,
    pub session_id: Option<String>,
    pub last_message: Option<String>,
    /// One line on what it waits for while it needs the user: the question it asked, the command it wants approved,
    /// or the closing line of its reply. `None` while it works, and in records written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// Which tool call the pending approval is for (`hook::approval_key`: who asked, the tool, what it touches), so a
    /// parallel call or a sub-agent finishing does not clear it. Only while `NeedsApproval`; absent in older records,
    /// which fall back to the plain rules in `status::next_status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    /// Picked when the agent was created; `None` leaves it to the CLI's own default. Passed again on resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A name the user gave the agent (right-click on its tab); shown instead of the conversation topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether it was ever given a turn: `Some(false)` from its creation, `Some(true)` from the first hook that only
    /// a turn sends (a prompt, a tool call, an approval, a finished or stopped turn; `hook::TURN_EVENTS`), or from a
    /// startup hook that names a resumed, compacted or forked conversation. Kept from then on through every status
    /// change, resume and lost tmux server. `None` in records written before it existed, which cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompted: Option<bool>,
    /// Its last report was the conversation's own finished turn (`Stop`), set only by a hook that knows this field: a
    /// question tool still open, an approval, a sub-agent's or any other later event clears it, and a record from an
    /// older BC Agents never has it. Only such a conversation is offered for closing to free memory.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_done: bool,
    /// Raised by every save of the record (`save`), so anyone holding an older copy can tell it changed since, even
    /// within the same second. Records from before it start at 0.
    #[serde(default)]
    pub rev: u64,
}

/// What a relaunch of an existing record opens, decided by `Agent::launch_intent` for every relaunch (the app's
/// Resume and Retry, reopening after a restart, the workbench's Resume).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchIntent {
    /// A new conversation: the old one's identity is not used, and is cleared (`relaunching`).
    Fresh,
    /// That exact conversation.
    ResumeById(String),
    /// "The latest conversation in this folder" (`--continue`, `--last`): for one with history but no recorded id.
    ResumeLatest,
}

impl Agent {
    /// The id of its conversation, when one is recorded (a blank one names nothing).
    pub fn named_session(&self) -> Option<&str> {
        self.session_id.as_deref().filter(|s| !s.trim().is_empty())
    }

    /// What a relaunch opens. `retry`: the launch before ended right as it started.
    ///
    /// - Never given a turn (`prompted` false): a new conversation, even if a startup hook named one. Resuming it by
    ///   "the latest conversation in this folder" would put another conversation's history into what the user
    ///   opened as a new one.
    /// - A recorded id: that conversation.
    /// - Given a turn but no id recorded: the folder's latest conversation.
    /// - A record from before `prompted`, with no id: the folder's latest, as it always did; except a Retry of one
    ///   with no reply on record, which starts fresh, since "the latest in this folder" could be another
    ///   conversation's.
    pub fn launch_intent(&self, retry: bool) -> LaunchIntent {
        match (self.prompted, self.named_session()) {
            (Some(false), _) => LaunchIntent::Fresh,
            (_, Some(id)) => LaunchIntent::ResumeById(id.to_string()),
            (Some(true), None) => LaunchIntent::ResumeLatest,
            (None, None) if retry && self.last_message.is_none() => LaunchIntent::Fresh,
            (None, None) => LaunchIntent::ResumeLatest,
        }
    }

    /// This record as a relaunch writes it before starting the process: `status` from now, and for a `fresh` start
    /// (a new conversation, not a resume) without the old conversation's identity, so a later turn that names no
    /// session never resumes the old one. A record from before `prompted` with a reply on record keeps that as a
    /// turn. Both relaunches (the app's and the workbench's) use it, on the record read under the record lock.
    pub fn relaunching(&self, status: Status, fresh: bool) -> Agent {
        let next = Agent { status, status_since: now_secs(), turn_done: false, ..self.clone() };
        if fresh {
            Agent { session_id: None, prompted: Some(false), ..next }
        } else if self.prompted.is_none() && self.last_message.is_some() {
            Agent { prompted: Some(true), ..next }
        } else {
            next
        }
    }

    /// The record after a relaunch whose replacement never started, field by field. `self` is the record as it is
    /// now, `before` as it was when the relaunch began, `written` as the relaunch wrote it. A hook's newer session id
    /// stays; otherwise the id the relaunch would have replaced comes back, whatever an ID-less hook (a prompt, a
    /// session end) wrote meanwhile. A turn on record, from before or from a late hook, stays. Every other field is
    /// the current one; the caller marks it exited.
    pub fn after_failed_relaunch(&self, before: &Agent, written: &Agent) -> Agent {
        let newer_id = self.named_session().is_some() && self.session_id != written.session_id;
        let session_id = if newer_id { self.session_id.clone() } else { before.session_id.clone() };
        let prompted = if self.prompted == Some(true) || before.prompted == Some(true) { Some(true) } else { before.prompted };
        Agent { session_id, prompted, ..self.clone() }
    }

    /// The status to show, corrected by the tmux pane (pane gone or dead -> exited).
    /// "Other" commands have no hook, so starting counts as running.
    pub fn effective_status(&self, panes: &HashMap<String, PaneInfo>) -> Status {
        // Left by a launch that died before its session existed: nothing runs, and Resume should be offered.
        if abandoned(self) {
            return Status::Exited;
        }
        if let Some(pane) = &self.pane_id {
            match panes.get(pane) {
                None => return Status::Exited,
                Some(info) if info.dead => return Status::Exited,
                // SessionEnd can arrive while the same terminal agent is still alive. Do not offer Resume over
                // an active process; subsequent hooks restore the more specific running/waiting state.
                Some(_) if self.status == Status::Exited => return Status::Running,
                // Old resumes already in memory/on disk can still say Starting. Apply the saved-session
                // idle state when reading them too, without restarting the pane or rewriting its record.
                Some(_) if self.kind == Kind::Codex && self.status == Status::Starting && self.session_id.is_some() => return Status::Idle,
                Some(_) => {}
            }
        }
        if self.kind == Kind::Other && self.status == Status::Starting {
            return Status::Running;
        }
        // agy's SessionStart fires only after the first prompt, not when its input box opens.
        if self.kind == Kind::Antigravity && self.status == Status::Starting {
            return Status::Idle;
        }
        self.status
    }
}

/// The status written to the pane's `@bca_status` when it is just started or resumed (for the tab bar dots).
/// "Other" commands have no hook and nothing changes it later, so it is marked running, as the sidebar's
/// `effective_status` does.
pub fn initial_tab_status(kind: Kind) -> Status {
    match kind {
        Kind::Other => Status::Running,
        Kind::Antigravity => Status::Idle,
        _ => Status::Starting,
    }
}

/// A tmux pane as it is now. Which page an agent is on always follows this `window_id`, never the one in its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneInfo {
    pub dead: bool,
    pub window_id: String,
    pub index: u32,
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn bca_home() -> PathBuf {
    match std::env::var_os("BCA_HOME") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".bca"),
    }
}

fn agents_dir() -> PathBuf {
    bca_home().join("agents")
}

/// Names keep only `[A-Za-z0-9._-]`, anything else becomes `-`; runs of `-` merge, a leading `-` or `.` and a
/// trailing `-` are dropped, and an empty name becomes `agent`.
/// The result always passes `is_safe_name`.
pub fn sanitize_name(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        let c = if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '-' };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim_start_matches(['-', '.']).trim_end_matches('-');
    if trimmed.is_empty() { "agent".to_string() } else { trimmed.to_string() }
}

/// `<agent>-<folder name>`; when taken, `-2`, `-3`, … is added.
/// A name also counts as taken when its tmux session name (`app_session::session_name`, which turns `.` into `_`) is
/// another name's: `claude-my.proj` and `claude-my_proj` would share one session.
pub fn make_name(command: &str, cwd: &Path, taken: &[String]) -> String {
    let program = Path::new(command).file_name().and_then(|s| s.to_str()).unwrap_or(command);
    let dir = cwd.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let base = sanitize_name(&format!("{program}-{dir}"));
    let sessions: Vec<String> = taken.iter().map(|t| crate::app_session::session_name(t)).collect();
    let free = |candidate: &String| !taken.contains(candidate) && !sessions.contains(&crate::app_session::session_name(candidate));
    if free(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(free)
        .expect("an endless sequence always has a free name")
}

/// The one rule for an agent name, wherever it comes from (a hook's `BCA_ID`, the app, the command line, a record
/// on disk): letters, digits, `.`, `_` and `-`, not starting with `.` or `-`. So it is a plain file name in
/// `agents/` and `inbox/` (never `.`, `..`, a path or a hidden file) and never read as an option by tmux.
pub fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

/// `is_safe_name` as an error for the caller to pass on.
pub fn check_name(name: &str) -> Res<()> {
    if is_safe_name(name) {
        Ok(())
    } else {
        Err(format!("{name:?} is not a valid conversation name: only letters, digits, ., _ and -, not starting with . or -"))
    }
}

fn agent_path(name: &str) -> Res<PathBuf> {
    check_name(name)?;
    Ok(agents_dir().join(format!("{name}.json")))
}

/// An exclusive lock on `<dir>/.lock`, released when the file is dropped (or its process dies).
pub(crate) fn lock_in(dir: &Path) -> Res<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".lock"))
        .map_err(|e| format!("Opening the lock of {} failed: {e}", dir.display()))?;
    file.lock().map_err(|e| format!("Locking {} failed: {e}", dir.display()))?;
    Ok(file)
}

/// Hold this from `load` to `save` when changing a record that a live agent's hooks may be changing too. Hooks
/// are separate processes and several fire at once (parallel tool calls); the app writes the same file. Each
/// writes the whole record back, so unlocked the later save undoes the earlier one's change. Keep nothing slow
/// between the two: every hook of every agent waits here.
///
/// Re-entrant within a thread: `save` takes it too, so a caller already holding it nests instead of waiting on
/// itself. Other threads and processes wait (an OS file lock on its own open file each time).
pub fn lock() -> Res<RecordLock> {
    lock_dir(&agents_dir())
}

/// The record lock for records in `dir`: one OS lock per thread at a time, nested holds counted.
fn lock_dir(dir: &Path) -> Res<RecordLock> {
    if HELD.with(|held| held.get()) > 0 {
        HELD.with(|held| held.set(held.get() + 1));
        return Ok(RecordLock { _file: None });
    }
    fs::create_dir_all(dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
    let file = lock_in(dir)?;
    HELD.with(|held| held.set(1));
    Ok(RecordLock { _file: Some(file) })
}

thread_local! {
    /// How many holds of the record lock this thread has open.
    static HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A hold of the record lock (`lock`); the outermost one releases it when dropped.
pub struct RecordLock {
    _file: Option<fs::File>,
}

impl Drop for RecordLock {
    fn drop(&mut self) {
        HELD.with(|held| held.set(held.get().saturating_sub(1)));
    }
}

/// Writes a temporary file and renames it, so a reader never sees half a file. Under the record lock (taken here
/// when the caller does not hold it), so the revision it allocates is read, raised and written by one writer at a
/// time.
pub fn save(agent: &Agent) -> Res<()> {
    check_name(&agent.name)?;
    save_in(&agents_dir(), agent)
}

fn save_in(dir: &Path, agent: &Agent) -> Res<()> {
    let dest = dir.join(format!("{}.json", agent.name));
    let _lock = lock_dir(dir)?;
    // One past both the copy being saved and what is on disk, so the revision only ever moves forward.
    let on_disk = fs::read(&dest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|v| v["rev"].as_u64())
        .unwrap_or(0);
    let agent = &Agent { rev: agent.rev.max(on_disk) + 1, ..agent.clone() };
    let text = serde_json::to_string_pretty(agent).map_err(|e| format!("Serializing failed: {e}"))?;
    // A temporary file of its own per save: two threads of one process saving the same record once shared
    // `.<name>.<pid>.tmp`, so one could rename the other's half-written file into place.
    crate::app_session::write_atomic(&dest, &text).map_err(|e| format!("Writing {} failed: {e}", dest.display()))
}

/// Like `save`, but only when no record of that name exists yet; `Ok(false)` when one does. The whole file
/// appears at once (written aside, then hard-linked into place, which fails if the name is taken).
pub fn save_new(agent: &Agent) -> Res<bool> {
    let dest = agent_path(&agent.name)?;
    let dir = agents_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
    let text = serde_json::to_string_pretty(agent).map_err(|e| format!("Serializing failed: {e}"))?;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".{}.{}.{seq}.new.tmp", agent.name, std::process::id()));
    fs::write(&tmp, text).map_err(|e| format!("Writing {} failed: {e}", tmp.display()))?;
    let linked = fs::hard_link(&tmp, &dest);
    let _ = fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(format!("Creating {} failed: {e}", dest.display())),
    }
}

/// Picks a free name and writes its record in one step under the agents lock, so two launches at the same moment
/// (two app windows, the app and `bca new`) cannot both take it: the second sees the first's file. The file
/// itself is created exclusively, in case a writer that does not take the lock got there first. `also_taken`:
/// names that are not free though no record has them.
///
/// The returned `Launch` marks the launch as in progress until it is dropped, or its process dies (see
/// `launching`): keep it until the new pane is on the record, or the record is released.
pub fn reserve(also_taken: &[String], command: &str, cwd: &Path, build: impl Fn(String) -> Agent) -> Res<(Agent, Launch)> {
    let _lock = lock()?;
    let mut taken: Vec<String> = list().0.into_iter().map(|a| a.name).collect();
    taken.extend_from_slice(also_taken);
    loop {
        let record = build(make_name(command, cwd, &taken));
        // Taken before the record exists, so nobody sees the record without its launch marked. Only tried: the
        // agents lock is held here, and a Resume holding this launch takes the agents lock next.
        if let Some(launch) = Launch::try_begin(&record.name)?
            && save_new(&record)?
        {
            return Ok((record, launch));
        }
        taken.push(record.name);
    }
}

/// A launch of the named agent in progress: an exclusive lock on `agents/.launch-<name>.lock`, held by the
/// launching process until dropped. A record still `Starting` with no pane and no launch holding this is left
/// from a launch that died before its session existed.
///
/// The file stays: only the lock says a launch runs. Removed on release, a launch already waiting on it would
/// get the old, unlinked file, invisible to `launching`, while a third launch locked a new one at the same path.
pub struct Launch {
    _file: fs::File,
}

/// Locks, in the order every launch takes them: the agent's `Launch`, then the socket's `Tmux::start_lock`,
/// then, briefly, the agents `lock`. `reserve` holds the agents lock and only tries a `Launch`.
impl Launch {
    /// Waits for any other launch of this agent (a create or a Resume) to finish first.
    pub fn begin(name: &str) -> Res<Launch> {
        let (path, file) = Self::open(name)?;
        file.lock().map_err(|e| format!("Locking {} failed: {e}", path.display()))?;
        Ok(Launch { _file: file })
    }

    /// `None` when another launch of this agent is in progress.
    fn try_begin(name: &str) -> Res<Option<Launch>> {
        let (path, file) = Self::open(name)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Launch { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(format!("Locking {} failed: {e}", path.display())),
        }
    }

    fn open(name: &str) -> Res<(PathBuf, fs::File)> {
        check_name(name)?;
        let dir = agents_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
        let path = launch_lock_path(name);
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)
            .map_err(|e| format!("Opening {} failed: {e}", path.display()))?;
        Ok((path, file))
    }
}

fn launch_lock_path(name: &str) -> PathBuf {
    agents_dir().join(format!(".launch-{name}.lock"))
}

/// Whether some process is launching the named agent right now (holds its `Launch`).
pub fn launching(name: &str) -> bool {
    if !is_safe_name(name) {
        return false;
    }
    let Ok(file) = fs::OpenOptions::new().write(true).open(launch_lock_path(name)) else { return false };
    matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
}

/// A record left `Starting` with no pane by a launch that is no longer running: it never got a session.
pub fn abandoned(agent: &Agent) -> bool {
    agent.pane_id.is_none() && agent.status == Status::Starting && !launching(&agent.name)
}

/// Undoes `reserve` after a failed start, only while the file is still that launch's: same creation, command and
/// folder, and no pane recorded (a pane means some other start succeeded under the name).
pub fn release(reserved: &Agent) -> Res<()> {
    let _lock = lock()?;
    match load(&reserved.name) {
        Ok(Some(current))
            if current.pane_id.is_none()
                && current.created_at == reserved.created_at
                && current.command == reserved.command
                && current.cwd == reserved.cwd =>
        {
            remove(&reserved.name)
        }
        _ => Ok(()),
    }
}

/// `Ok(None)` when the file does not exist.
pub fn load(name: &str) -> Res<Option<Agent>> {
    let path = agent_path(name)?;
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("{} is malformed: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Reading {} failed: {e}", path.display())),
    }
}

pub fn remove(name: &str) -> Res<()> {
    match fs::remove_file(agent_path(name)?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Deleting {name} failed: {e}")),
    }
}

/// Reads every agent. A bad file does not fail the whole list; its problem is returned separately.
pub fn list() -> (Vec<Agent>, Vec<String>) {
    let dir = agents_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut agents = Vec::new();
    let mut problems = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_agent_file = path.extension().is_some_and(|e| e == "json")
            && !path.file_name().and_then(|n| n.to_str()).unwrap_or(".").starts_with('.');
        if !is_agent_file {
            continue;
        }
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Agent>(&text) {
                // A record whose name is not one BC Agents makes would be joined into paths and tmux commands: left out.
                Ok(agent) if !is_safe_name(&agent.name) => problems.push(format!("{} names the conversation {:?}, which is not a valid name; skipped", path.display(),
                    agent.name)),
                Ok(agent) => agents.push(agent),
                Err(e) => problems.push(format!("{} is malformed: {e}", path.display())),
            },
            Err(e) => problems.push(format!("Reading {} failed: {e}", path.display())),
        }
    }
    (agents, problems)
}

/// A row to sort: the agent, its corrected status and the window its pane is in now (None when the pane is gone).
#[derive(Clone, Debug)]
pub struct Entry {
    pub agent: Agent,
    pub status: Status,
    pub window: Option<String>,
}

/// Within needs reply, a question to the user comes before a finished turn, as in the app's waiting list: the hook's
/// `waiting_for` (the question asked, or the reply's closing line) ends on a question mark.
fn asks_question(agent: &Agent, status: Status) -> bool {
    let end = |text: &str| text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '`' | '~' | ')')).ends_with('?');
    status == Status::NeedsReply && agent.waiting_for.as_deref().is_some_and(end)
}

/// Needs approval -> needs reply (questions, then finished turns) -> running -> starting/idle -> exited; within a
/// group, the longest waiting first.
pub fn sorted_entries(agents: Vec<Agent>, panes: &HashMap<String, PaneInfo>) -> Vec<Entry> {
    let mut entries: Vec<Entry> = agents
        .into_iter()
        .map(|agent| {
            let status = agent.effective_status(panes);
            let window = agent.pane_id.as_ref().and_then(|p| panes.get(p)).map(|info| info.window_id.clone());
            Entry { agent, status, window }
        })
        .collect();
    entries.sort_by(|a, b| {
        let key = |e: &Entry| (e.status.rank(), !asks_question(&e.agent, e.status), e.agent.status_since);
        key(a).cmp(&key(b)).then_with(|| a.agent.name.cmp(&b.agent.name))
    });
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relaunch_forgets_the_finished_turn() {
        let done = Agent { turn_done: true, session_id: Some("s".into()), ..sample("done", Status::Exited, 5, "%1") };
        for fresh in [false, true] {
            let restarted = done.relaunching(Status::Starting, fresh);
            assert_eq!((restarted.status, restarted.turn_done), (Status::Starting, false));
        }
        assert_eq!(done.relaunching(Status::Starting, false).session_id, done.session_id);
    }

    fn read_record(dir: &Path, name: &str) -> Agent {
        serde_json::from_str(&fs::read_to_string(dir.join(format!("{name}.json"))).unwrap()).unwrap()
    }

    #[test]
    fn every_save_raises_the_revision() {
        let dir = std::env::temp_dir().join(format!("bca-rev-{}", std::process::id()));
        let a = sample("rev-test", Status::NeedsReply, 5, "%1");
        save_in(&dir, &a).unwrap();
        let first = read_record(&dir, "rev-test");
        assert_eq!(first.rev, a.rev + 1);
        // Same second, same status: still a new revision.
        save_in(&dir, &first).unwrap();
        assert_eq!(read_record(&dir, "rev-test").rev, first.rev + 1);
        // A writer holding an older copy still moves the revision forward, never back.
        save_in(&dir, &a).unwrap();
        assert_eq!(read_record(&dir, "rev-test").rev, first.rev + 2);
        // A record from before the fields reads as revision 0 with no finished turn.
        let mut old = serde_json::to_value(&a).unwrap();
        old.as_object_mut().unwrap().remove("rev");
        let old: Agent = serde_json::from_value(old).unwrap();
        assert_eq!((old.rev, old.turn_done), (0, false));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_saves_get_distinct_increasing_revisions() {
        let dir = std::env::temp_dir().join(format!("bca-rev-race-{}", std::process::id()));
        for trial in 0..60 {
            let a = sample("race", Status::NeedsReply, trial, "%1");
            save_in(&dir, &a).unwrap();
            let start = read_record(&dir, "race").rev;
            // Two writers holding the same old copy, as a hook and the app would, saving at the same moment.
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let writers: Vec<_> = (0..2)
                .map(|_| {
                    let (dir, a, barrier) = (dir.clone(), a.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        save_in(&dir, &a).unwrap();
                    })
                })
                .collect();
            writers.into_iter().for_each(|w| w.join().unwrap());
            assert_eq!(read_record(&dir, "race").rev, start + 2, "trial {trial}: two saves, two revisions");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_record_lock_nests_within_a_thread() {
        let dir = std::env::temp_dir().join(format!("bca-lock-nest-{}", std::process::id()));
        let outer = lock_dir(&dir).unwrap();
        // A save under a held lock must not wait on itself.
        save_in(&dir, &sample("nested", Status::Idle, 1, "%1")).unwrap();
        // Another thread waits until the outer hold is released.
        let (tx, rx) = std::sync::mpsc::channel();
        let other = {
            let dir = dir.clone();
            std::thread::spawn(move || {
                let _held = lock_dir(&dir).unwrap();
                tx.send(()).unwrap();
            })
        };
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "another thread got the held lock");
        drop(outer);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        other.join().unwrap();
        HELD.with(|held| assert_eq!(held.get(), 0));
        fs::remove_dir_all(&dir).unwrap();
    }

    fn sample(name: &str, status: Status, since: u64, pane: &str) -> Agent {
        Agent {
            name: name.to_string(),
            kind: Kind::Claude,
            command: "claude".to_string(),
            cwd: "/tmp".to_string(),
            created_at: 1,
            status,
            status_since: since,
            window_id: Some("@1".to_string()),
            pane_id: Some(pane.to_string()),
            session_id: None,
            last_message: None, waiting_for: None, approval: None,
            model: None,
            effort: None,
            label: None,
            prompted: None, turn_done: false, rev: 0,
        }
    }

    fn live(panes: &[&str]) -> HashMap<String, PaneInfo> {
        panes
            .iter()
            .map(|p| (p.to_string(), PaneInfo { dead: false, window_id: "@1".to_string(), index: 1 }))
            .collect()
    }

    #[test]
    fn name_basic() {
        assert_eq!(make_name("claude", Path::new("/work/myproj"), &[]), "claude-myproj");
    }

    #[test]
    fn name_collision_gets_suffix() {
        let taken = vec!["claude-myproj".to_string()];
        assert_eq!(make_name("claude", Path::new("/a/myproj"), &taken), "claude-myproj-2");
        let taken = vec!["claude-myproj".to_string(), "claude-myproj-2".to_string()];
        assert_eq!(make_name("claude", Path::new("/b/myproj"), &taken), "claude-myproj-3");
    }

    #[test]
    fn name_chinese_dir_is_replaced() {
        assert_eq!(make_name("codex", Path::new("/tmp/x/中文 目录"), &[]), "codex");
        assert_eq!(make_name("codex", Path::new("/tmp/中文 proj 2"), &[]), "codex-proj-2");
    }

    #[test]
    fn name_all_replaced_falls_back() {
        assert_eq!(sanitize_name("中文"), "agent");
        assert_eq!(sanitize_name(""), "agent");
        assert_eq!(sanitize_name("a b/c"), "a-b-c");
        assert_eq!(sanitize_name("v1.2_x"), "v1.2_x");
    }

    #[test]
    fn name_uses_program_basename() {
        assert_eq!(make_name("/usr/bin/gemini", Path::new("/w/p"), &[]), "gemini-p");
    }

    #[test]
    fn safe_names() {
        assert!(is_safe_name("claude-a.b_c"));
        assert!(is_safe_name("claude-my_proj-2"));
        for bad in ["", ".", "..", "../x", "..x", ".hidden", "-t", "a/b", "a b", "a\\b", "x:y", "名字"] {
            assert!(!is_safe_name(bad), "{bad:?}");
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn sanitized_names_are_always_safe() {
        assert_eq!(sanitize_name(".."), "agent");
        assert_eq!(sanitize_name("."), "agent");
        assert_eq!(sanitize_name("../etc"), "etc");
        assert_eq!(sanitize_name(".config"), "config");
        assert_eq!(sanitize_name("-.-x"), "x");
        for raw in ["", ".", "..", "../..", "-.", ".-.", "a/../b", "中文", "x.", "_x"] {
            assert!(is_safe_name(&sanitize_name(raw)), "{raw:?} -> {:?}", sanitize_name(raw));
        }
    }

    #[test]
    fn load_save_remove_and_launch_refuse_unsafe_names() {
        // Refused before any path is built: nothing under BCA_HOME is read, written or deleted.
        for bad in [".", "..", "../x", "../agents/x", ".x", "a/b"] {
            assert!(load(bad).is_err(), "load {bad:?}");
            assert!(remove(bad).is_err(), "remove {bad:?}");
            assert!(Launch::begin(bad).is_err(), "launch {bad:?}");
            assert!(!launching(bad), "launching {bad:?}");
            let record = sample(bad, Status::Idle, 1, "%1");
            assert!(save(&record).is_err(), "save {bad:?}");
            assert!(save_new(&record).is_err(), "save_new {bad:?}");
        }
    }

    #[test]
    fn threads_saving_one_record_never_publish_a_partial_file() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = std::env::temp_dir().join(format!("bca-agent-saves-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("claude-x.json");
        let done = AtomicBool::new(false);
        let broken = std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut broken = Vec::new();
                while !done.load(Ordering::SeqCst) {
                    if let Ok(text) = fs::read_to_string(&path)
                        && serde_json::from_str::<Agent>(&text).is_err()
                    {
                        broken.push(text.len());
                    }
                }
                broken
            });
            let writers: Vec<_> = (0..8).map(|n| {
                let dir = &dir;
                scope.spawn(move || {
                    let mut record = sample("claude-x", Status::Idle, n, "%1");
                    record.last_message = Some(format!("{n}").repeat(64 * 1024 * (n as usize + 1)));
                    (0..20).filter_map(|_| save_in(dir, &record).err()).collect::<Vec<_>>()
                })
            }).collect();
            let failed: Vec<_> = writers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect();
            done.store(true, Ordering::SeqCst);
            (reader.join().unwrap(), failed)
        });
        let (broken, failed) = broken;
        // The record and the record lock's file (saves take it), nothing half-written.
        let leftovers: Vec<_> =
            fs::read_dir(&dir).unwrap().filter_map(Result::ok).map(|e| e.file_name()).filter(|n| n != ".lock").collect();
        fs::remove_dir_all(&dir).unwrap();
        assert!(broken.is_empty(), "partial records seen, lengths {broken:?}");
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }

    #[test]
    fn names_that_share_a_tmux_session_are_kept_apart() {
        // tmux turns `.` into `_`: claude-my.proj and claude-my_proj would both be session claude-my_proj.
        let taken = vec!["claude-my.proj".to_string()];
        assert_eq!(make_name("claude", Path::new("/w/my_proj"), &taken), "claude-my_proj-2");
        let taken = vec!["claude-my_proj".to_string()];
        assert_eq!(make_name("claude", Path::new("/w/my.proj"), &taken), "claude-my.proj-2");
        let taken = vec!["claude-my_proj".to_string(), "claude-my.proj-2".to_string()];
        assert_eq!(make_name("claude", Path::new("/w/my.proj"), &taken), "claude-my.proj-3");
        // Unrelated names are unaffected.
        assert_eq!(make_name("claude", Path::new("/w/my.proj"), &["claude-other".to_string()]), "claude-my.proj");
    }

    #[test]
    fn sort_groups_then_oldest_first() {
        let agents = vec![
            sample("exited", Status::Exited, 1, "%1"),
            sample("idle", Status::Idle, 5, "%2"),
            sample("run-new", Status::Running, 50, "%3"),
            sample("reply-old", Status::NeedsReply, 10, "%4"),
            sample("approve", Status::NeedsApproval, 99, "%5"),
            sample("run-old", Status::Running, 20, "%6"),
            sample("reply-new", Status::NeedsReply, 30, "%7"),
        ];
        let panes = live(&["%2", "%3", "%4", "%5", "%6", "%7"]);
        let order: Vec<String> = sorted_entries(agents, &panes).into_iter().map(|e| e.agent.name).collect();
        assert_eq!(order, ["approve", "reply-old", "reply-new", "run-old", "run-new", "idle", "exited"]);
    }

    #[test]
    fn a_question_comes_before_an_older_finished_turn() {
        // `bca jump` goes to the first one: the question blocks on the user, the result can wait.
        let mut asking = sample("asking", Status::NeedsReply, 50, "%1");
        asking.waiting_for = Some("**Shall I merge it now?**".into());
        let mut done = sample("done", Status::NeedsReply, 10, "%2");
        done.waiting_for = Some("Fixed.".into());
        let mut quoted = sample("example", Status::NeedsReply, 20, "%3");
        quoted.waiting_for = Some("Which option do you prefer?".into());
        let approve = sample("approve", Status::NeedsApproval, 99, "%4");
        let order: Vec<String> = sorted_entries(vec![done, asking, approve, quoted], &live(&["%1", "%2", "%3", "%4"]))
            .into_iter().map(|e| e.agent.name).collect();
        assert_eq!(order, ["approve", "example", "asking", "done"]);
    }

    #[test]
    fn live_pane_overrides_a_stale_session_end() {
        let a = sample("alive", Status::Exited, 100, "%7");
        assert_eq!(a.effective_status(&live(&["%7"])), Status::Running);
        assert_eq!(a.effective_status(&live(&[])), Status::Exited);
    }

    #[test]
    fn legacy_resumed_codex_is_idle_without_restarting_its_live_pane() {
        let mut a = sample("legacy-codex", Status::Starting, 100, "%7");
        a.kind = Kind::Codex;
        a.session_id = Some("saved-conversation".to_string());
        assert_eq!(a.effective_status(&live(&["%7"])), Status::Idle);
        // Reading the display state must not rewrite the record or require a new hook.
        assert_eq!(a.status, Status::Starting);
        assert_eq!(a.status_since, 100);
        assert_eq!(a.pane_id.as_deref(), Some("%7"));
        assert_eq!(a.session_id.as_deref(), Some("saved-conversation"));
        assert_eq!(a.effective_status(&HashMap::new()), Status::Exited);
        let dead = HashMap::from([("%7".to_string(), PaneInfo { dead: true, window_id: "@1".to_string(), index: 0 })]);
        assert_eq!(a.effective_status(&dead), Status::Exited);
        // Starting with no pane and no launch holding it (`abandoned`): left by a launch that died. A launch
        // still running keeps it Starting; tests/session_records.rs covers that with a real reservation.
        a.pane_id = None;
        a.name = format!("no-launch-holds-this-{}", std::process::id());
        assert_eq!(a.effective_status(&live(&["%7"])), Status::Exited);
    }

    #[test]
    fn legacy_startup_projection_preserves_activity_and_other_providers() {
        let mut a = sample("codex", Status::Starting, 100, "%7");
        a.kind = Kind::Codex;
        assert_eq!(a.effective_status(&live(&["%7"])), Status::Starting);
        a.session_id = Some("saved-conversation".to_string());
        for status in [Status::Running, Status::NeedsApproval, Status::NeedsReply, Status::Idle] {
            a.status = status;
            assert_eq!(a.effective_status(&live(&["%7"])), status);
        }
        a.status = Status::Starting;
        for kind in [Kind::Claude, Kind::CodeBuddy, Kind::Kimi] {
            a.kind = kind;
            assert_eq!(a.effective_status(&live(&["%7"])), Status::Starting);
        }
    }

    #[test]
    fn missing_or_dead_pane_sorts_as_exited() {
        let agents = vec![
            sample("gone", Status::NeedsApproval, 1, "%9"),
            sample("dead", Status::Running, 1, "%8"),
            sample("alive", Status::Idle, 100, "%7"),
        ];
        let mut panes = live(&["%7"]);
        panes.insert("%8".to_string(), PaneInfo { dead: true, window_id: "@2".to_string(), index: 1 });
        let entries = sorted_entries(agents, &panes);
        assert_eq!(entries[0].agent.name, "alive");
        assert_eq!(entries[1].status, Status::Exited);
        assert_eq!(entries[2].status, Status::Exited);
    }

    #[test]
    fn entry_window_comes_from_tmux_not_from_the_stored_id() {
        // The file says @1 (the page it opened on), but the pane has since been moved beside @7
        let a = sample("moved", Status::Running, 1, "%1");
        assert_eq!(a.window_id.as_deref(), Some("@1"));
        let mut panes = live(&["%1"]);
        panes.insert("%1".to_string(), PaneInfo { dead: false, window_id: "@7".to_string(), index: 2 });
        let entries = sorted_entries(vec![a, sample("gone", Status::Running, 1, "%9")], &panes);
        assert_eq!(entries[0].window.as_deref(), Some("@7"));
        assert_eq!(entries[1].window, None);
    }

    #[test]
    fn other_kind_starting_shows_running() {
        let mut a = sample("sh-x", Status::Starting, 1, "%1");
        a.kind = Kind::Other;
        assert_eq!(a.effective_status(&live(&["%1"])), Status::Running);
        assert_eq!(a.effective_status(&HashMap::new()), Status::Exited);
        a.kind = Kind::Claude;
        assert_eq!(a.effective_status(&live(&["%1"])), Status::Starting);
    }

    #[test]
    fn json_roundtrip_has_spec_fields() {
        let a = sample("claude-p", Status::NeedsReply, 7, "%1");
        let v: serde_json::Value = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(v["kind"], "claude");
        assert_eq!(v["status"], "needs_reply");
        assert!(v["session_id"].is_null());
        assert_eq!(v["pane_id"], "%1");
    }

    #[test]
    fn launch_intent_for_every_kind_of_record() {
        use LaunchIntent::*;
        let base = sample("r", Status::Exited, 1, "%1");
        let case = |id: Option<&str>, prompted: Option<bool>, work: bool| Agent {
            session_id: id.map(Into::into), prompted, last_message: work.then(|| "Done.".to_string()), ..base.clone()
        };
        let id = || ResumeById("s-1".into());
        // (session id, prompted, reply on record) -> (Resume, Retry)
        let table: [(Option<&str>, Option<bool>, bool, LaunchIntent, LaunchIntent); 12] = [
            (Some("s-1"), Some(true), false, id(), id()),
            (Some("s-1"), Some(true), true, id(), id()),
            (Some("s-1"), Some(false), false, Fresh, Fresh),
            (Some("s-1"), Some(false), true, Fresh, Fresh),
            (Some("s-1"), None, false, id(), id()),
            (Some("s-1"), None, true, id(), id()),
            (None, Some(true), false, ResumeLatest, ResumeLatest),
            (None, Some(true), true, ResumeLatest, ResumeLatest),
            (None, Some(false), false, Fresh, Fresh),
            (None, Some(false), true, Fresh, Fresh),
            (None, None, false, ResumeLatest, Fresh),
            (None, None, true, ResumeLatest, ResumeLatest),
        ];
        for (session, prompted, work, resume, retry) in table {
            let record = case(session, prompted, work);
            assert_eq!(record.launch_intent(false), resume, "resume {session:?} {prompted:?} {work}");
            assert_eq!(record.launch_intent(true), retry, "retry {session:?} {prompted:?} {work}");
        }
        // A blank id names nothing.
        assert_eq!(case(Some("  "), None, false).launch_intent(true), Fresh);
        // A startup hook's id names an empty conversation, whatever the status.
        for status in [Status::Starting, Status::Idle, Status::Exited] {
            assert_eq!(Agent { status, ..case(Some("startup-id"), Some(false), false) }.launch_intent(false), Fresh);
        }
    }

    #[test]
    fn a_relaunch_keeps_a_turn_and_a_fresh_one_forgets_the_old_conversation() {
        let prompted = Agent { prompted: Some(true), session_id: Some("A".into()), ..sample("p", Status::Exited, 1, "%1") };
        let resumed = prompted.relaunching(Status::Starting, false);
        assert_eq!((resumed.session_id.as_deref(), resumed.prompted, resumed.status), (Some("A"), Some(true), Status::Starting));
        let fresh = prompted.relaunching(Status::Starting, true);
        assert_eq!((fresh.session_id, fresh.prompted), (None, Some(false)));
        // From before `prompted`: a reply on record is kept as a turn, so a Retry after this launch resumes again.
        let legacy = |reply: Option<&str>| Agent { last_message: reply.map(Into::into), ..sample("legacy", Status::Exited, 5, "%1") };
        let worked = legacy(Some("Done.")).relaunching(Status::Starting, false);
        assert_eq!((worked.prompted, worked.launch_intent(true)), (Some(true), LaunchIntent::ResumeLatest));
        let untouched = legacy(None).relaunching(Status::Starting, false);
        assert_eq!((untouched.prompted, untouched.launch_intent(true)), (None, LaunchIntent::Fresh));
        // Read back from a record written before the field existed.
        let mut old = serde_json::to_value(sample("old", Status::Exited, 1, "%1")).unwrap();
        old.as_object_mut().unwrap().remove("prompted");
        assert_eq!(serde_json::from_value::<Agent>(old).unwrap().prompted, None);
    }

    #[test]
    fn a_failed_relaunch_keeps_identity_field_by_field() {
        let before = Agent { session_id: Some("A".into()), prompted: Some(false), ..sample("r", Status::Exited, 1, "%1") };
        // A fresh relaunch wrote no id and no turn.
        let written = before.relaunching(Status::Starting, true);
        let back = written.after_failed_relaunch(&before, &written);
        assert_eq!((back.session_id.as_deref(), back.prompted), (Some("A"), Some(false)));
        // An ID-less prompt landed: its turn stays, and A still comes back.
        let prompt = Agent { prompted: Some(true), status: Status::Running, ..written.clone() };
        let back = prompt.after_failed_relaunch(&before, &written);
        assert_eq!((back.session_id.as_deref(), back.prompted, back.status), (Some("A"), Some(true), Status::Running));
        // An ID-less session end: A comes back.
        let ended = Agent { status: Status::Exited, ..written.clone() };
        assert_eq!(ended.after_failed_relaunch(&before, &written).session_id.as_deref(), Some("A"));
        // A hook named a newer conversation: it stays.
        let named = Agent { session_id: Some("B".into()), prompted: Some(true), ..written.clone() };
        let back = named.after_failed_relaunch(&before, &written);
        assert_eq!((back.session_id.as_deref(), back.prompted), (Some("B"), Some(true)));
        // A resume by id: a hook repeating that id is not newer, and the turn from before stays.
        let prompted = Agent { prompted: Some(true), ..before.clone() };
        let resumed = prompted.relaunching(Status::Starting, false);
        let back = resumed.after_failed_relaunch(&prompted, &resumed);
        assert_eq!((back.session_id.as_deref(), back.prompted), (Some("A"), Some(true)));
        // A record from before `prompted` stays without it.
        let legacy = Agent { session_id: None, prompted: None, ..before.clone() };
        let fresh = legacy.relaunching(Status::Starting, true);
        assert_eq!(fresh.after_failed_relaunch(&legacy, &fresh).prompted, None);
    }
}

#[cfg(test)]
mod initial_tab_status_tests {
    use super::*;

    #[test]
    fn hookless_commands_show_running_on_tabs() {
        assert_eq!(initial_tab_status(Kind::Other), Status::Running);
        assert_eq!(initial_tab_status(Kind::Claude), Status::Starting);
        assert_eq!(initial_tab_status(Kind::Codex), Status::Starting);
    }
}
