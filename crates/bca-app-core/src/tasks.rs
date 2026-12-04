//! Projects and tasks (APP-SPEC-B1). A task is a named set of agents started in one project folder; a project is
//! just a folder that has tasks. Stored in `<home>/tasks.json`, written only by the app (hooks never touch it).

use bca::platform::Canonical;
use crate::config::{Config, write_atomic};
use crate::{layout, session};
use serde::{Deserialize, Serialize};
use bca::agent::{self, Res};
use bca::branch::Place;
use bca::sandbox::Sandbox;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    /// Absolute project folder; every agent of the task starts there.
    pub project: String,
    pub name: String,
    /// The name was made by the app (empty name at creation, or a folder name from the migration), so the
    /// frontend shows the first agent's topic instead. Renaming it by hand turns this off.
    /// Old files have no such field; serde's default for a bool would be false, so it says `true` itself.
    #[serde(default = "yes")]
    pub auto_name: bool,
    pub created_at: u64,
    #[serde(default)]
    pub agents: Vec<String>,
    /// Its agents work in worktrees of their own (`bca::branch::place`) when the project is a Git repository. Off
    /// for tasks from before the choice existed, whose agents shared the project folder.
    #[serde(default)]
    pub worktree: bool,
    /// Where its agents run: on this computer (tasks from before the choice), or isolated in Docker, each in a clone
    /// of its own (`bca::sandbox`).
    #[serde(default, skip_serializing_if = "Sandbox::is_host")]
    pub sandbox: Sandbox,
    /// A pull request's new failing checks and review comments go to the agent without a click.
    #[serde(default)]
    pub auto_feedback: bool,
    /// Its agents were ended to be picked up later (Suspend Task, Remove Project); opening one resumes it and the task.
    #[serde(default)]
    pub suspended: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskFile {
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    /// The sidebar's dragged order of project folders, by path. The display sorts by it first; folders it does not
    /// name keep the newest-first default, so an old file without it looks exactly as before.
    #[serde(default)]
    pub project_order: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub task_order: BTreeMap<String, Vec<String>>,
    /// The sidebar's dragged order of a task's conversations, by task id. Tasks it does not name keep the
    /// status-first default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_order: BTreeMap<String, Vec<String>>,
}

/// Model and effort picked for a new agent; `None` leaves each to the CLI's default.
#[derive(Clone, Copy, Default)]
pub struct Pick<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
}

/// What the frontend gets after a change, plus the name of the agent the change started (if any).
#[derive(Serialize)]
pub struct Changed {
    pub file: TaskFile,
    pub agent: Option<String>,
}

/// An agent as far as grouping is concerned.
pub struct AgentRef {
    pub name: String,
    pub cwd: String,
    pub created_at: u64,
}

/// Where a task's new agent works.
fn place_for(worktree: bool, sandbox: Sandbox, task_name: &str) -> Place {
    if sandbox == Sandbox::Isolated {
        return Place::Isolated { task: Some(task_name.to_string()) };
    }
    if worktree { Place::Worktree { task: Some(task_name.to_string()) } } else { Place::Here }
}

/// The project an agent's folder belongs to: for an own worktree `<parent>/<repo>-wt/<name>[/sub]` (`branch::place`)
/// the checkout `<parent>/<repo>[/sub]` when it exists, else the folder itself. So an agent that belongs to no task
/// (started with `bca new` in the app) joins its project's task, not a task of its worktree.
pub fn project_of(cwd: &str) -> String {
    let path = Path::new(cwd);
    let Some(wt) = path.ancestors().skip(1).find(|d| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("-wt"))) else {
        return cwd.to_string();
    };
    let repo = wt.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix("-wt")).unwrap_or_default();
    let sub: std::path::PathBuf = path.components().skip(wt.components().count() + 1).collect();
    let project = wt.parent().map(|parent| parent.join(repo)).map(|p| if sub.as_os_str().is_empty() { p } else { p.join(sub) });
    match project {
        Some(project) if !repo.is_empty() && project.is_dir() => project.to_string_lossy().into_owned(),
        _ => cwd.to_string(),
    }
}

fn dir_name(path: &str) -> String {
    Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string()
}

fn newest<'a>(tasks: impl Iterator<Item = &'a Task>) -> Option<&'a Task> {
    tasks.max_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)))
}

/// `t-<ms>`, bumped until it is not taken.
fn unique_id(tasks: &[Task], mut now_ms: u64) -> String {
    loop {
        let id = format!("t-{now_ms}");
        if !tasks.iter().any(|t| t.id == id) {
            return id;
        }
        now_ms += 1;
    }
}

/// Puts every agent that is in no task into one: the project's newest task, or a new task named after the folder.
/// With an empty `file` this is the A1 migration (one task per folder). Also repairs a `current` that points nowhere.
pub fn adopt_orphans(mut file: TaskFile, agents: &[AgentRef], now_ms: u64) -> TaskFile {
    let mut orphans: Vec<&AgentRef> =
        agents.iter().filter(|a| !file.tasks.iter().any(|t| t.agents.contains(&a.name))).collect();
    // Oldest first, so a folder's task is born at its oldest agent and later ones join it.
    orphans.sort_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)));
    for a in orphans {
        let home = newest(file.tasks.iter().filter(|t| t.project == a.cwd)).map(|t| t.id.clone());
        match home.and_then(|id| file.tasks.iter_mut().find(|t| t.id == id)) {
            Some(task) => task.agents.push(a.name.clone()),
            None => {
                let id = unique_id(&file.tasks, now_ms);
                file.tasks.push(Task {
                    id,
                    project: a.cwd.clone(),
                    name: dir_name(&a.cwd),
                    auto_name: true,
                    created_at: a.created_at,
                    agents: vec![a.name.clone()],
                    ..Task::default()
                });
            }
        }
    }
    if file.current.as_ref().is_none_or(|c| !file.tasks.iter().any(|t| &t.id == c)) {
        file.current = newest(file.tasks.iter()).map(|t| t.id.clone());
    }
    file
}

/// Mends names that point at the wrong agent. An agent's record can be deleted outside the app (`bca act close`
/// in one of its sessions, say) while a task still lists its name; a later agent could then get the same name and
/// belong to two tasks (11-21: claude-Workspace-10 in both LLL and Nalu Lab). `gone(name)` says the record no
/// longer exists: such names are dropped. A name still in several tasks stays only in the newest task made no
/// later than its agent (the one it was created into or added to), else in the newest task.
pub fn repair_names(mut file: TaskFile, agents: &[AgentRef], gone: impl Fn(&str) -> bool) -> TaskFile {
    for t in &mut file.tasks {
        t.agents.retain(|name| !gone(name));
    }
    for a in agents {
        let owners: Vec<&Task> = file.tasks.iter().filter(|t| t.agents.contains(&a.name)).collect();
        if owners.len() < 2 {
            continue;
        }
        let keep = newest(owners.iter().copied().filter(|t| t.created_at <= a.created_at))
            .or_else(|| newest(owners.iter().copied()))
            .map(|t| t.id.clone());
        for t in &mut file.tasks {
            if Some(&t.id) != keep.as_ref() {
                t.agents.retain(|name| name != &a.name);
            }
        }
    }
    for (task_id, order) in file.agent_order.iter_mut() {
        if let Some(task) = file.tasks.iter().find(|t| &t.id == task_id) {
            order.retain(|name| task.agents.contains(name));
        }
    }
    file
}

/// "Task N", N = the project's task count plus one.
pub fn default_name(file: &TaskFile, project: &str) -> String {
    unused_name(file, project, &Default::default())
}

/// "Task N" with an N no task of `project` is named with and not in `taken` (numbers of branches and worktrees
/// earlier tasks left), starting from the project's task count plus one: after a delete or suspend a new task does
/// not repeat an old one's name, branch and worktree.
pub fn unused_name(file: &TaskFile, project: &str, taken: &std::collections::BTreeSet<u32>) -> String {
    let own: Vec<&Task> = file.tasks.iter().filter(|t| t.project == project).collect();
    let named = own.iter().filter_map(|t| t.name.strip_prefix("Task ")?.parse::<u32>().ok()).max().unwrap_or(0);
    let mut n = (own.len() as u32 + 1).max(named + 1);
    while taken.contains(&n) {
        n += 1;
    }
    format!("Task {n}")
}

/// The N of every `bca/task-N…` branch in `project`'s repository (none when it is not one).
fn taken_numbers(project: &str) -> std::collections::BTreeSet<u32> {
    let out = std::process::Command::new("git")
        .args(["-C", project, "for-each-ref", "--format=%(refname:short)", "refs/heads/bca/"])
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return Default::default() };
    String::from_utf8_lossy(&out.stdout).lines().filter_map(branch_number).collect()
}

fn branch_number(branch: &str) -> Option<u32> {
    let rest = branch.strip_prefix("bca/task-")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = rest[digits.len()..].chars().next();
    matches!(after, None | Some('/' | '-')).then(|| digits.parse().ok()).flatten()
}

/// Drops the task. When it was the current one, the newest task of the same project takes over, else the newest
/// task anywhere, else nothing.
pub fn remove_task(mut file: TaskFile, id: &str) -> TaskFile {
    let Some(gone) = file.tasks.iter().find(|t| t.id == id).cloned() else { return file };
    file.tasks.retain(|t| t.id != id);
    if let Some(order) = file.task_order.get_mut(&gone.project) {
        order.retain(|task_id| task_id != id);
        if order.is_empty() {
            file.task_order.remove(&gone.project);
        }
    }
    file.agent_order.remove(id);
    if file.current.as_deref() == Some(id) {
        let next = newest(file.tasks.iter().filter(|t| t.project == gone.project)).or_else(|| newest(file.tasks.iter()));
        file.current = next.map(|t| t.id.clone());
    }
    file
}

pub fn forget_agent(mut file: TaskFile, name: &str) -> TaskFile {
    for t in &mut file.tasks {
        t.agents.retain(|a| a != name);
    }
    file
}

/// Moves an agent (by its session name) into `to_id`: it belongs to exactly one task afterwards, and an agent
/// that belonged to no task is adopted too. `current` stays put — which task's layout is on screen is a view,
/// not ownership (APP-SPEC-B1). Dragging onto its own task is a no-op.
pub fn move_agent_file(mut file: TaskFile, name: &str, to_id: &str) -> TaskFile {
    if name.is_empty() || !file.tasks.iter().any(|t| t.id == to_id) {
        return file;
    }
    let owner = file.tasks.iter().find(|t| t.agents.iter().any(|a| a == name)).map(|t| t.id.clone());
    if owner.as_deref() == Some(to_id) {
        return file;
    }
    for t in &mut file.tasks {
        t.agents.retain(|a| a != name);
    }
    file.tasks.iter_mut().find(|t| t.id == to_id).expect("target was checked").agents.push(name.to_string());
    file
}

/// A task in `project` named after its folder, holding `agent`, which leaves every other task.
pub fn new_task_with_agent(mut file: TaskFile, project: &str, agent: &str, now_ms: u64, now_secs: u64) -> TaskFile {
    for t in &mut file.tasks {
        t.agents.retain(|a| a != agent);
    }
    let name = Path::new(project).file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty());
    let (name, auto_name) = match name {
        Some(n) => (n, false),
        None => (default_name(&file, project), true),
    };
    let id = unique_id(&file.tasks, now_ms);
    file.tasks.push(Task { id, project: project.to_string(), name, auto_name, created_at: now_secs, agents: vec![agent.to_string()], ..Task::default() });
    file
}

/// Stores the order the sidebar was dragged into. The frontend sends the whole displayed order, so nothing here has
/// to reconstruct it: paths that are no project of any task are dropped, repeats collapse to their first place, and
/// folders left out keep the newest-first default. No task, agent or layout is touched.
pub fn project_order_file(mut file: TaskFile, paths: &[String]) -> TaskFile {
    let mut order: Vec<String> = Vec::new();
    for path in paths {
        if file.tasks.iter().any(|t| &t.project == path) && !order.iter().any(|p| p == path) {
            order.push(path.clone());
        }
    }
    file.project_order = order;
    file
}

fn task_order_file(mut file: TaskFile, project: &str, ids: &[String]) -> TaskFile {
    let mut order = Vec::new();
    for id in ids {
        if file.tasks.iter().any(|t| t.project == project && &t.id == id) && !order.contains(id) {
            order.push(id.clone());
        }
    }
    if order.is_empty() {
        file.task_order.remove(project);
    } else {
        file.task_order.insert(project.to_string(), order);
    }
    file
}

fn agent_order_file(mut file: TaskFile, task_id: &str, names: &[String]) -> TaskFile {
    let Some(task) = file.tasks.iter().find(|t| t.id == task_id) else { return file };
    let mut order = Vec::new();
    for name in names {
        if task.agents.contains(name) && !order.contains(name) {
            order.push(name.clone());
        }
    }
    if order.is_empty() {
        file.agent_order.remove(task_id);
    } else {
        file.agent_order.insert(task_id.to_string(), order);
    }
    file
}

pub(super) fn file_path(cfg: &Config) -> std::path::PathBuf {
    cfg.home.join("tasks.json")
}

pub fn read(cfg: &Config) -> Res<Option<TaskFile>> {
    let path = file_path(cfg);
    let Some(text) = bca::app_session::read_optional_text(&path)
        .map_err(|e| format!("read {} failed: {e}", path.display()))? else { return Ok(None) };
    serde_json::from_str(&text).map(Some).map_err(|e| format!("{} is not valid: {e}", path.display()))
}

pub fn write(cfg: &Config, file: &TaskFile) -> Res<()> {
    let text = serde_json::to_string_pretty(file).map_err(|e| format!("encode tasks failed: {e}"))?;
    write_atomic(&file_path(cfg), &text)
}

/// Ends agent `name` resumably (`session::end_resumable`); a name with no record has nothing to end.
fn end_resumable(name: &str) -> Res<()> {
    if agent::is_safe_name(name) && agent::load(name)?.is_some() {
        session::end_resumable(name)?;
    }
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn canonical_dir(path: &str) -> Res<String> {
    let dir = Path::new(path).canonical().map_err(|e| format!("directory {path} unusable: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    Ok(dir.to_string_lossy().to_string())
}

/// Every change reads, edits and writes `tasks.json` while holding the lock; commands may arrive in parallel.
/// Starting an agent (tmux, the CLI: up to seconds) happens outside it, so loading and editing the task list never
/// waits on a launch; `launching` counts those in flight.
#[derive(Default)]
pub struct Tasks {
    lock: Mutex<()>,
    launching: AtomicUsize,
    /// Opening a pinned role (Project Manager, Daily Analysis, a bot): its lookup and its creation are one step.
    pinned: Mutex<()>,
}

/// Counts a launch in flight while held.
struct Launching<'a>(&'a AtomicUsize);

impl<'a> Launching<'a> {
    fn start(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Launching(count)
    }
}

impl Drop for Launching<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Tasks {
    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        // Nothing inside the lock leaves the file half-written, so a poisoned lock is safe to reuse.
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn current_file(cfg: &Config) -> Res<TaskFile> {
        Ok(read(cfg)?.unwrap_or_default())
    }

    /// Startup: read the file (or migrate from the existing agents) and adopt agents that belong to no task.
    pub fn load(&self, cfg: &Config) -> Res<TaskFile> {
        let _held = self.guard();
        let file = Self::current_file(cfg)?;
        let (agents, _) = agent::list();
        let refs: Vec<AgentRef> =
            agents.into_iter().map(|a| AgentRef { name: a.name, cwd: project_of(&a.cwd), created_at: a.created_at }).collect();
        // A record that cannot be read is not gone: only a missing file drops its name.
        let repaired = repair_names(file.clone(), &refs, |name| !agent::is_safe_name(name) || matches!(agent::load(name), Ok(None)));
        // An agent being launched has a record but is not in the file until its launch finishes: not an orphan.
        let adopted = if self.launching.load(Ordering::SeqCst) == 0 { adopt_orphans(repaired, &refs, now_ms()) } else { repaired };
        if adopted != file {
            write(cfg, &adopted)?;
        }
        Ok(adopted)
    }

    /// New task in `project` with its first agent; becomes the current task. `worktree`: its agents get worktrees of
    /// their own (in a Git project), now and when added later.
    pub fn create(&self, cfg: &Config, project: &str, name: &str, kind: &str, pick: Pick, worktree: bool) -> Res<Changed> {
        self.create_in(cfg, project, name, kind, pick, worktree, Sandbox::Host)
    }

    /// `create`, its agents running where `sandbox` says (an isolated task always gives each agent a clone of its own).
    #[allow(clippy::too_many_arguments)]
    pub fn create_in(&self, cfg: &Config, project: &str, name: &str, kind: &str, pick: Pick, worktree: bool, sandbox: Sandbox) -> Res<Changed> {
        self.create_via(cfg, project, name, worktree, sandbox, |project, place| session::create_offered_agent_placed(cfg, kind, project, pick.model, pick.effort, place))
    }

    /// A new task in `project` whose agent is started as `command` with `extra` after its flags: a conversation
    /// resumed on this machine from another one's checkpoint (`fleet::resume_here`).
    pub fn create_resumed(&self, cfg: &Config, project: &str, name: &str, command: &str, pick: Pick, extra: &[String]) -> Res<Changed> {
        self.create_via(cfg, project, name, false, Sandbox::Host, |project, _| session::create_agent_with(cfg, command, project, pick.model, pick.effort, extra))
    }

    fn create_via(&self, cfg: &Config, project: &str, name: &str, worktree: bool, sandbox: Sandbox, launch: impl FnOnce(&str, &Place) -> Res<String>) -> Res<Changed> {
        let project = canonical_dir(project)?;
        // Named before the launch, which names the agent's worktree and branch after it.
        let (name, auto_name) = match name.trim() {
            "" => (unused_name(&{ let _held = self.guard(); Self::current_file(cfg)? }, &project, &taken_numbers(&project)), true),
            n => (n.to_string(), false),
        };
        let place = place_for(worktree, sandbox, &name);
        // The file lock is taken before the launch stops counting, so no `load` sees the new agent as an orphan.
        let (agent, _held) = {
            let _launching = Launching::start(&self.launching);
            let agent = launch(&project, &place)?;
            (agent, self.guard())
        };
        let mut file = Self::current_file(cfg)?;
        let id = unique_id(&file.tasks, now_ms());
        file.tasks.push(Task { id: id.clone(), project, name, auto_name, created_at: agent::now_secs(), agents: vec![agent.clone()], worktree, sandbox, ..Task::default() });
        file.current = Some(id);
        write(cfg, &file)?;
        Ok(Changed { file, agent: Some(agent) })
    }

    /// A conversation dropped on a folder that has no task yet: a new task there, named after the folder, takes it
    /// over from its old task. No new session starts.
    pub fn create_with_agent(&self, cfg: &Config, project: &str, agent: &str) -> Res<TaskFile> {
        agent::check_name(agent)?;
        let _held = self.guard();
        let project = canonical_dir(project)?;
        let file = Self::current_file(cfg)?;
        if !file.tasks.iter().any(|t| t.agents.iter().any(|a| a == agent)) {
            return Err(format!("no agent {agent}"));
        }
        let file = new_task_with_agent(file, &project, agent, now_ms(), agent::now_secs());
        write(cfg, &file)?;
        Ok(file)
    }

    pub fn add_agent(&self, cfg: &Config, task_id: &str, kind: &str, pick: Pick) -> Res<Changed> {
        self.add_agent_via(cfg, task_id, |project, place| session::create_offered_agent_placed(cfg, kind, project, pick.model, pick.effort, place))
    }

    /// A task deleted while its new agent was starting leaves that agent without a task: the next `load` adopts it
    /// into a task of its folder, as any orphan.
    fn add_agent_via(&self, cfg: &Config, task_id: &str, launch: impl FnOnce(&str, &Place) -> Res<String>) -> Res<Changed> {
        let (project, place) = {
            let _held = self.guard();
            let file = Self::current_file(cfg)?;
            let task = file.tasks.iter().find(|t| t.id == task_id).ok_or_else(|| format!("no task {task_id}"))?;
            (task.project.clone(), place_for(task.worktree, task.sandbox, &task.name))
        };
        let (agent, _held) = {
            let _launching = Launching::start(&self.launching);
            let agent = launch(&project, &place)?;
            (agent, self.guard())
        };
        let mut file = Self::current_file(cfg)?;
        let task = file.tasks.iter_mut().find(|t| t.id == task_id).ok_or_else(|| format!("no task {task_id}"))?;
        task.agents.push(agent.clone());
        write(cfg, &file)?;
        Ok(Changed { file, agent: Some(agent) })
    }

    /// A pinned role's task (the one whose project is `dir`): created the first time, given an agent again after it
    /// was ended, left alone while it has one. Two opens at once give one task.
    pub fn open_pinned(&self, cfg: &Config, dir: &str, name: &str, kind: &str, pick: Pick) -> Res<Changed> {
        self.open_pinned_via(cfg, dir, name, |project, _| session::create_offered_agent(cfg, kind, project, pick.model, pick.effort))
    }

    fn open_pinned_via(&self, cfg: &Config, dir: &str, name: &str, launch: impl FnOnce(&str, &Place) -> Res<String>) -> Res<Changed> {
        let _pinned = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.load(cfg)?;
        match file.tasks.iter().find(|t| t.project == dir) {
            // Ending it (the tab's ×) leaves the task empty; a click on the row starts it again.
            Some(t) if t.agents.is_empty() => {
                let id = t.id.clone();
                self.add_agent_via(cfg, &id, launch)
            }
            Some(_) => Ok(Changed { file, agent: None }),
            None => self.create_via(cfg, dir, name, false, Sandbox::Host, launch),
        }
    }

    /// Turns the task's automatic sending of pull request feedback on or off.
    pub fn set_auto_feedback(&self, cfg: &Config, task_id: &str, on: bool) -> Res<TaskFile> {
        let _held = self.guard();
        let mut file = Self::current_file(cfg)?;
        file.tasks.iter_mut().find(|t| t.id == task_id).ok_or_else(|| format!("no task {task_id}"))?.auto_feedback = on;
        write(cfg, &file)?;
        Ok(file)
    }

    pub fn rename(&self, cfg: &Config, task_id: &str, name: &str) -> Res<TaskFile> {
        let _held = self.guard();
        let mut file = Self::current_file(cfg)?;
        let name = name.trim();
        if name.is_empty() {
            return Err("task name is empty".to_string());
        }
        let task = file.tasks.iter_mut().find(|t| t.id == task_id).ok_or_else(|| format!("no task {task_id}"))?;
        task.name = name.to_string();
        task.auto_name = false;
        write(cfg, &file)?;
        Ok(file)
    }

    pub fn set_current(&self, cfg: &Config, task_id: &str) -> Res<TaskFile> {
        let _held = self.guard();
        let mut file = Self::current_file(cfg)?;
        if !file.tasks.iter().any(|t| t.id == task_id) {
            return Err(format!("no task {task_id}"));
        }
        file.current = Some(task_id.to_string());
        write(cfg, &file)?;
        Ok(file)
    }

    /// Ends the task's agents, deletes its layout and the task. If an agent cannot be ended the task stays (the
    /// agents already ended are gone from it on the next try, since a missing record counts as ended).
    pub fn delete(&self, cfg: &Config, task_id: &str) -> Res<TaskFile> {
        let _held = self.guard();
        let file = Self::current_file(cfg)?;
        let task = file.tasks.iter().find(|t| t.id == task_id).ok_or_else(|| format!("no task {task_id}"))?;
        for name in &task.agents {
            // A name no record can have (not `is_safe_name`) has nothing to end.
            if agent::is_safe_name(name) && agent::load(name)?.is_some() {
                session::kill_agent(name)?;
            }
        }
        layout::remove(cfg, task_id)?;
        let file = remove_task(file, task_id);
        write(cfg, &file)?;
        Ok(file)
    }

    /// Suspends task `task_id`: see `suspend_where`.
    pub fn suspend(&self, cfg: &Config, task_id: &str) -> Res<TaskFile> {
        let file = self.suspend_where(cfg, |t| t.id == task_id, end_resumable)?;
        if !file.tasks.iter().any(|t| t.id == task_id) {
            return Err(format!("no task {task_id}"));
        }
        Ok(file)
    }

    /// Suspends every task of `project` (Remove Project): see `suspend_where`.
    pub fn suspend_project(&self, cfg: &Config, project: &str) -> Res<TaskFile> {
        self.suspend_where(cfg, |t| t.project == project, end_resumable)
    }

    /// Ends each agent of the tasks `which` picks with `end` and marks those tasks `suspended`. The tasks, the agent
    /// records, transcripts and worktrees stay, so opening a conversation later resumes it. Ending waits on the
    /// agents (seconds each), so it runs outside the file lock. Every agent is tried; a task whose agents did not
    /// all end is left unmarked, and the first failure is returned.
    fn suspend_where(&self, cfg: &Config, which: impl Fn(&Task) -> bool, end: impl Fn(&str) -> Res<()>) -> Res<TaskFile> {
        let picked: Vec<Task> = {
            let _held = self.guard();
            Self::current_file(cfg)?.tasks.into_iter().filter(|t| which(t)).collect()
        };
        let mut failures: Vec<(String, String)> = Vec::new();
        for task in &picked {
            failures.extend(task.agents.iter().filter_map(|name| end(name).err()).map(|e| (task.id.clone(), e)));
        }
        let _held = self.guard();
        let mut file = Self::current_file(cfg)?;
        for task in file.tasks.iter_mut().filter(|t| picked.iter().any(|p| p.id == t.id) && !failures.iter().any(|(id, _)| *id == t.id)) {
            task.suspended = true;
        }
        write(cfg, &file)?;
        match failures.into_iter().next() {
            Some((_, e)) => Err(e),
            None => Ok(file),
        }
    }

    /// Marks the task suspended or not, nothing else (Resume Task; opening one of its conversations).
    pub fn set_suspended(&self, cfg: &Config, task_id: &str, on: bool) -> Res<TaskFile> {
        let _held = self.guard();
        let mut file = Self::current_file(cfg)?;
        file.tasks.iter_mut().find(|t| t.id == task_id).ok_or_else(|| format!("no task {task_id}"))?.suspended = on;
        write(cfg, &file)?;
        Ok(file)
    }

    /// Ends one agent and takes its name off its task.
    pub fn kill_agent(&self, cfg: &Config, name: &str) -> Res<TaskFile> {
        agent::check_name(name)?;
        let _held = self.guard();
        session::kill_agent(name)?;
        let file = forget_agent(Self::current_file(cfg)?, name);
        write(cfg, &file)?;
        Ok(file)
    }

    /// Dragging an agent's tab onto another task changes only its ownership: the agent keeps running and no
    /// layout file is touched. `current` stays put, so the dock keeps showing whatever it was showing.
    pub fn move_agent(&self, cfg: &Config, name: &str, to_id: &str) -> Res<TaskFile> {
        agent::check_name(name)?;
        let _held = self.guard();
        let file = Self::current_file(cfg)?;
        if !file.tasks.iter().any(|t| t.id == to_id) {
            return Err(format!("no task {to_id}"));
        }
        let file = move_agent_file(file, name, to_id);
        write(cfg, &file)?;
        Ok(file)
    }

    /// Dragging a project folder onto another changes only the sidebar order. `current` stays put: which layout is
    /// on screen is a view, not a place in the list.
    pub fn reorder_projects(&self, cfg: &Config, paths: &[String]) -> Res<TaskFile> {
        let _held = self.guard();
        let file = project_order_file(Self::current_file(cfg)?, paths);
        write(cfg, &file)?;
        Ok(file)
    }

    pub fn reorder_tasks(&self, cfg: &Config, project: &str, ids: &[String]) -> Res<TaskFile> {
        let _held = self.guard();
        let file = task_order_file(Self::current_file(cfg)?, project, ids);
        write(cfg, &file)?;
        Ok(file)
    }

    pub fn reorder_agents(&self, cfg: &Config, task_id: &str, names: &[String]) -> Res<TaskFile> {
        let _held = self.guard();
        let file = agent_order_file(Self::current_file(cfg)?, task_id, names);
        write(cfg, &file)?;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_isolated_task_places_each_agent_in_a_clone_and_old_files_run_on_the_host() {
        assert_eq!(place_for(false, Sandbox::Isolated, "T"), Place::Isolated { task: Some("T".into()) });
        assert_eq!(place_for(true, Sandbox::Host, "T"), Place::Worktree { task: Some("T".into()) });
        assert_eq!(place_for(false, Sandbox::Host, "T"), Place::Here);
        let old: Task = serde_json::from_str(r#"{"id":"t-1","project":"/p","name":"T","created_at":1}"#).unwrap();
        assert_eq!(old.sandbox, Sandbox::Host);
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("sandbox"), "the default is not written: {text}");
        let isolated = Task { sandbox: Sandbox::Isolated, ..old };
        let back: Task = serde_json::from_str(&serde_json::to_string(&isolated).unwrap()).unwrap();
        assert_eq!(back.sandbox, Sandbox::Isolated);
    }

    fn aref(name: &str, cwd: &str, created_at: u64) -> AgentRef {
        AgentRef { name: name.into(), cwd: cwd.into(), created_at }
    }

    fn task(id: &str, project: &str, created_at: u64, agents: &[&str]) -> Task {
        Task {
            id: id.into(),
            project: project.into(),
            name: id.into(),
            auto_name: true,
            created_at,
            agents: agents.iter().map(|s| s.to_string()).collect(),
            ..Task::default()
        }
    }

    #[test]
    fn an_own_worktree_belongs_to_its_project() {
        let root = std::env::temp_dir().join(format!("bca-project-of-{}", std::process::id()));
        std::fs::create_dir_all(root.join("proj/sub")).unwrap();
        std::fs::create_dir_all(root.join("proj-wt/t-claude-proj/sub")).unwrap();
        std::fs::create_dir_all(root.join("gone-wt/x")).unwrap();
        let at = |p: &str| root.join(p).to_string_lossy().into_owned();
        assert_eq!(project_of(&at("proj-wt/t-claude-proj")), at("proj"));
        assert_eq!(project_of(&at("proj-wt/t-claude-proj/sub")), at("proj/sub"));
        assert_eq!(project_of(&at("gone-wt/x")), at("gone-wt/x"), "no such checkout: the folder itself");
        assert_eq!(project_of(&at("proj")), at("proj"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_makes_one_task_per_folder_named_after_it() {
        let agents = [
            aref("claude-a", "/w/alpha", 100),
            aref("codex-a", "/w/alpha", 150),
            aref("claude-b", "/w/café beta", 200),
        ];
        let got = adopt_orphans(TaskFile::default(), &agents, 5_000);
        assert_eq!(got.tasks.len(), 2);
        let alpha = got.tasks.iter().find(|t| t.project == "/w/alpha").unwrap();
        assert_eq!((alpha.name.as_str(), alpha.created_at), ("alpha", 100));
        assert!(alpha.auto_name);
        assert_eq!(alpha.agents, ["claude-a", "codex-a"]);
        let beta = got.tasks.iter().find(|t| t.project == "/w/café beta").unwrap();
        assert_eq!(beta.name, "café beta");
        assert_ne!(alpha.id, beta.id);
        assert_eq!(got.current.as_deref(), Some(beta.id.as_str()));
    }

    #[test]
    fn orphan_joins_the_newest_task_of_its_folder() {
        let file = TaskFile {
            current: Some("t-1".into()),
            tasks: vec![task("t-1", "/w/a", 10, &["x"]), task("t-2", "/w/a", 20, &["y"]), task("t-3", "/w/b", 30, &["z"])],
            ..Default::default()
        };
        let agents = [aref("x", "/w/a", 1), aref("y", "/w/a", 2), aref("z", "/w/b", 3), aref("lost", "/w/a", 4)];
        let got = adopt_orphans(file, &agents, 9);
        assert_eq!(got.tasks[0].agents, ["x"]);
        assert_eq!(got.tasks[1].agents, ["y", "lost"]);
        assert_eq!(got.tasks[2].agents, ["z"]);
        assert_eq!(got.current.as_deref(), Some("t-1"));
    }

    #[test]
    fn orphan_in_a_folder_without_tasks_gets_a_new_task_with_a_fresh_id() {
        let file = TaskFile { current: Some("t-9".into()), tasks: vec![task("t-9", "/w/a", 10, &["x"])], ..Default::default() };
        let got = adopt_orphans(file, &[aref("x", "/w/a", 1), aref("n", "/w/new", 2)], 9);
        assert_eq!(got.tasks.len(), 2);
        assert_eq!(got.tasks[1].name, "new");
        // "t-9" is taken, so the id is bumped.
        assert_eq!(got.tasks[1].id, "t-10");
    }

    #[test]
    fn nothing_changes_when_every_agent_already_has_a_task() {
        let file = TaskFile { current: Some("t-1".into()), tasks: vec![task("t-1", "/w/a", 10, &["x"])], ..Default::default() };
        assert_eq!(adopt_orphans(file.clone(), &[aref("x", "/w/a", 1)], 9), file);
    }

    #[test]
    fn a_current_that_points_nowhere_is_moved_to_the_newest_task() {
        let file = TaskFile { current: Some("t-gone".into()), tasks: vec![task("t-1", "/w/a", 10, &[]), task("t-2", "/w/b", 20, &[])], ..Default::default() };
        assert_eq!(adopt_orphans(file, &[], 9).current.as_deref(), Some("t-2"));
    }

    #[test]
    fn a_dropped_agent_makes_a_task_named_after_the_folder() {
        let file = TaskFile { current: Some("t-1".into()), tasks: vec![task("t-1", "/w/a", 1, &["p", "q"])], ..Default::default() };
        let file = new_task_with_agent(file, "/w/LLM", "q", 5, 6);
        assert_eq!(file.tasks[0].agents, vec!["p".to_string()]);
        let made = &file.tasks[1];
        assert_eq!((made.project.as_str(), made.name.as_str(), made.auto_name), ("/w/LLM", "LLM", false));
        assert_eq!(made.agents, vec!["q".to_string()]);
        assert_eq!(file.current.as_deref(), Some("t-1"));
    }

    #[test]
    fn default_name_counts_only_the_projects_own_tasks() {
        let file = TaskFile { current: None, tasks: vec![task("t-1", "/w/a", 1, &[]), task("t-2", "/w/b", 2, &[]), task("t-3", "/w/a", 3, &[])], ..Default::default() };
        assert_eq!(default_name(&file, "/w/a"), "Task 3");
        assert_eq!(default_name(&file, "/w/c"), "Task 1");
    }

    #[test]
    fn a_new_name_skips_numbers_earlier_tasks_left_behind() {
        let mut file = TaskFile { current: None, tasks: vec![task("t-1", "/w/a", 1, &[])], ..Default::default() };
        file.tasks[0].name = "Task 4".into();
        assert_eq!(unused_name(&file, "/w/a", &Default::default()), "Task 5");
        let taken = [1, 2].into_iter().collect();
        assert_eq!(unused_name(&file, "/w/b", &taken), "Task 3");
        assert_eq!(branch_number("bca/task-12/claude-intranet"), Some(12));
        assert_eq!(branch_number("bca/task-3-2"), Some(3));
        assert_eq!(branch_number("bca/taskforce"), None);
        assert_eq!(branch_number("bca/task-1x/a"), None);
    }

    fn three() -> TaskFile {
        TaskFile {
            current: Some("t-2".into()),
            tasks: vec![task("t-1", "/w/a", 10, &["p"]), task("t-2", "/w/a", 20, &["q"]), task("t-3", "/w/b", 30, &["r"])],
            ..Default::default()
        }
    }

    #[test]
    fn deleting_the_current_task_moves_to_the_newest_in_its_project_then_to_any() {
        let got = remove_task(three(), "t-2");
        assert_eq!(got.current.as_deref(), Some("t-1"));
        assert_eq!(got.tasks.len(), 2);
        let got = remove_task(remove_task(three(), "t-1"), "t-2");
        assert_eq!(got.current.as_deref(), Some("t-3"));
        let got = remove_task(got, "t-3");
        assert_eq!((got.current, got.tasks.len()), (None, 0));
    }

    #[test]
    fn deleting_another_task_keeps_the_current_one() {
        let got = remove_task(three(), "t-3");
        assert_eq!(got.current.as_deref(), Some("t-2"));
        assert_eq!(remove_task(three(), "t-nope"), three());
    }

    #[test]
    fn forgetting_an_agent_removes_its_name_everywhere() {
        let got = forget_agent(three(), "q");
        assert!(got.tasks[1].agents.is_empty());
        assert_eq!(got.tasks[0].agents, ["p"]);
    }

    #[test]
    fn file_round_trips_and_matches_the_spec_shape() {
        let dir = std::env::temp_dir().join(format!("bca-tasks-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config { home: dir.clone(), socket: "s".into(), bca_bin: "bca".into(), user_statusline: None };
        assert_eq!(read(&cfg).unwrap(), None);
        let file = TaskFile { current: Some("t-1".into()), tasks: vec![task("t-1", "/w/café", 7, &["claude-a"])], ..Default::default() };
        write(&cfg, &file).unwrap();
        assert_eq!(read(&cfg).unwrap(), Some(file));
        let spec = r#"{ "current": "t-1762430000000",
            "tasks": [{ "id": "t-1762430000000", "project": "/abs/p", "name": "Fix sign-in", "created_at": 1, "agents": ["claude-xxx"] }] }"#;
        std::fs::write(dir.join("tasks.json"), spec).unwrap();
        let got = read(&cfg).unwrap().unwrap();
        assert_eq!(got.tasks[0].name, "Fix sign-in");
        // A B1 file has no `auto_name`; those tasks count as auto-named.
        assert!(got.tasks[0].auto_name);
        std::fs::write(dir.join("tasks.json"), spec.replace("\"agents\"", "\"auto_name\": false, \"agents\"")).unwrap();
        assert!(!read(&cfg).unwrap().unwrap().tasks[0].auto_name);
        std::fs::write(dir.join("tasks.json"), "{oops").unwrap();
        assert!(read(&cfg).unwrap_err().contains("tasks.json"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn moving_an_agent_changes_only_its_task() {
        let got = move_agent_file(three(), "q", "t-1");
        assert_eq!(got.tasks[0].agents, ["p", "q"]);
        assert!(got.tasks[1].agents.is_empty());
        assert_eq!(got.tasks[2].agents, ["r"]);
        assert_eq!(got.current.as_deref(), Some("t-2"));
    }

    #[test]
    fn dropping_an_agent_on_its_own_task_changes_nothing() {
        assert_eq!(move_agent_file(three(), "q", "t-2"), three());
    }

    #[test]
    fn moving_to_a_missing_task_or_without_a_name_changes_nothing() {
        assert_eq!(move_agent_file(three(), "q", "t-nope"), three());
        assert_eq!(move_agent_file(three(), "", "t-1"), three());
    }

    #[test]
    fn a_dragged_order_is_stored_and_names_only_real_projects_once() {
        let got = project_order_file(three(), &["/w/b".into(), "/w/a".into(), "/w/ghost".into(), "/w/b".into()]);
        assert_eq!(got.project_order, ["/w/b", "/w/a"]);
        // Reordering is a view change: no task, agent or current moved.
        assert_eq!(got.tasks, three().tasks);
        assert_eq!(got.current, three().current);
    }

    #[test]
    fn an_empty_order_hands_the_sidebar_back_to_the_newest_first_default() {
        let mut file = three();
        file.project_order = vec!["/w/b".into()];
        assert!(project_order_file(file, &[]).project_order.is_empty());
    }

    #[test]
    fn a_file_written_before_dragging_existed_reads_with_no_manual_order() {
        let file: TaskFile = serde_json::from_str(r#"{"current":null,"tasks":[]}"#).unwrap();
        assert!(file.project_order.is_empty());
        assert!(file.task_order.is_empty());
    }

    #[test]
    fn a_task_order_is_saved_for_its_own_project_and_cleaned_up_on_delete() {
        let file = three();
        let got = task_order_file(file.clone(), "/w/a", &["t-1".into(), "t-3".into(), "t-1".into(), "t-2".into()]);
        assert_eq!(got.task_order["/w/a"], ["t-1", "t-2"]);
        assert_eq!(got.tasks, file.tasks);
        assert_eq!(got.current, file.current);
        let got: TaskFile = serde_json::from_str(&serde_json::to_string(&got).unwrap()).unwrap();
        let got = remove_task(got, "t-1");
        assert_eq!(got.task_order["/w/a"], ["t-2"]);
        assert!(remove_task(got, "t-2").task_order.is_empty());
    }

    #[test]
    fn an_agent_order_keeps_only_the_tasks_own_agents_and_goes_with_the_task() {
        let mut file = three();
        file.tasks[0].agents = vec!["p".into(), "s".into(), "u".into()];
        let got = agent_order_file(file.clone(), "t-1", &["u".into(), "q".into(), "p".into(), "u".into()]);
        assert_eq!(got.agent_order["t-1"], ["u", "p"]);
        assert_eq!(got.tasks, file.tasks);
        assert!(agent_order_file(file.clone(), "t-missing", &["p".into()]).agent_order.is_empty());
        let got: TaskFile = serde_json::from_str(&serde_json::to_string(&got).unwrap()).unwrap();
        assert!(remove_task(got, "t-1").agent_order.is_empty());
    }

    #[test]
    fn a_name_left_by_a_deleted_agent_is_dropped_and_a_reused_one_stays_with_its_own_task() {
        // "q" was deleted outside the app while t-1 listed it; a new "q" was then created with t-2.
        let mut file = three();
        file.tasks[0].agents.push("q".into());
        file.tasks[0].agents.push("old".into());
        file.agent_order.insert("t-1".into(), vec!["q".into(), "p".into(), "old".into()]);
        let agents = [aref("p", "/w/a", 10), aref("q", "/w/a", 20), aref("r", "/w/b", 30)];
        let got = repair_names(file, &agents, |name| name == "old");
        assert_eq!(got.tasks[0].agents, ["p"]);
        assert_eq!(got.tasks[1].agents, ["q"]);
        assert_eq!(got.agent_order["t-1"], ["p"]);
        // Nothing to mend: unchanged.
        assert_eq!(repair_names(got.clone(), &agents, |_| false), got);
    }

    #[test]
    fn a_stray_agent_is_adopted_and_old_duplicates_are_repaired() {
        let mut file = three();
        file.tasks[2].agents.push("q".into()); // "q" was mistakenly in two tasks
        let got = move_agent_file(file, "q", "t-1");
        assert_eq!(got.tasks[0].agents, ["p", "q"]);
        assert!(got.tasks[1].agents.is_empty());
        assert_eq!(got.tasks[2].agents, ["r"]);
        // A second, unrelated drag on the repaired file still works.
        let got = move_agent_file(got, "stray", "t-3");
        assert_eq!(got.tasks[2].agents, ["r", "stray"]);
    }

    fn scratch(tag: &str) -> (Config, String) {
        let home = std::env::temp_dir().join(format!("bca-tasks-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project = project.canonical().unwrap().to_string_lossy().into_owned();
        (Config { home, socket: "s".into(), bca_bin: "bca".into(), user_statusline: None }, project)
    }

    #[test]
    fn a_slow_launch_does_not_hold_up_loading_or_editing_the_task_list() {
        let (cfg, project) = scratch("slow-launch");
        let tasks = Tasks::default();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, starts) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|threads| {
            let (tasks, cfg, project) = (&tasks, &cfg, &project);
            let launch = threads.spawn(move || tasks.create_via(cfg, project, "slow", true, Sandbox::Host, move |_, place| {
                assert_eq!(place, &Place::Worktree { task: Some("slow".into()) });
                started.send(()).unwrap();
                held.recv().ok();
                Ok("bca-test-slow-launch".to_string())
            }));
            starts.recv().unwrap();
            // tmux is still starting the agent: the window's own reads and edits answer at once.
            let (done, finished) = std::sync::mpsc::channel();
            threads.spawn(move || {
                done.send(tasks.load(cfg).map(|f| f.tasks.len())).unwrap();
            });
            let loaded = finished.recv_timeout(std::time::Duration::from_secs(2)).expect("load waited for the launch");
            assert_eq!(loaded, Ok(0));
            release.send(()).unwrap();
            let changed = launch.join().unwrap().unwrap();
            assert_eq!(changed.agent.as_deref(), Some("bca-test-slow-launch"));
            let file = read(cfg).unwrap().unwrap();
            assert_eq!(file.tasks.len(), 1);
            assert_eq!(file.tasks[0].agents, ["bca-test-slow-launch"]);
            assert!(file.tasks[0].worktree, "the choice is kept for agents added later");
        });
        let _ = std::fs::remove_dir_all(&cfg.home);
    }

    #[test]
    fn the_suspended_mark_round_trips_and_an_older_file_reads_as_not_suspended() {
        let (cfg, _) = scratch("suspended-file");
        let mut file = three();
        file.tasks[1].suspended = true;
        write(&cfg, &file).unwrap();
        assert_eq!(read(&cfg).unwrap(), Some(file));
        let old = r#"{ "current": "t-1", "tasks": [{ "id": "t-1", "project": "/p", "name": "n", "created_at": 1, "agents": ["a"] }] }"#;
        std::fs::write(file_path(&cfg), old).unwrap();
        assert!(!read(&cfg).unwrap().unwrap().tasks[0].suspended);
        let _ = std::fs::remove_dir_all(&cfg.home);
    }

    #[test]
    fn suspending_ends_every_agent_of_the_picked_tasks_and_keeps_them() {
        let (cfg, _) = scratch("suspend");
        let tasks = Tasks::default();
        let mut file = three();
        file.tasks[0].agents.push("s".into());
        write(&cfg, &file).unwrap();
        let ended = Mutex::new(Vec::new());
        let end = |name: &str| {
            ended.lock().unwrap().push(name.to_string());
            Ok(())
        };
        // Remove Project: every task of /w/a, nothing of /w/b.
        let got = tasks.suspend_where(&cfg, |t| t.project == "/w/a", end).unwrap();
        assert_eq!(*ended.lock().unwrap(), ["p", "s", "q"]);
        assert_eq!(got.tasks.iter().map(|t| t.suspended).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(got.tasks.iter().map(|t| t.agents.clone()).collect::<Vec<_>>(), file.tasks.iter().map(|t| t.agents.clone()).collect::<Vec<_>>());
        assert_eq!(read(&cfg).unwrap(), Some(got));
        let got = tasks.set_suspended(&cfg, "t-1", false).unwrap();
        assert!(!got.tasks[0].suspended && got.tasks[1].suspended);
        let _ = std::fs::remove_dir_all(&cfg.home);
    }

    #[test]
    fn a_task_whose_agent_did_not_end_is_not_marked_but_the_others_are() {
        let (cfg, _) = scratch("suspend-fail");
        let tasks = Tasks::default();
        write(&cfg, &three()).unwrap();
        let end = |name: &str| if name == "q" { Err("q did not end".to_string()) } else { Ok(()) };
        assert_eq!(tasks.suspend_where(&cfg, |_| true, end).unwrap_err(), "q did not end");
        let got = read(&cfg).unwrap().unwrap();
        assert_eq!(got.tasks.iter().map(|t| t.suspended).collect::<Vec<_>>(), [true, false, true]);
        assert!(tasks.suspend(&cfg, "t-missing").unwrap_err().contains("no task"));
        let _ = std::fs::remove_dir_all(&cfg.home);
    }

    #[test]
    fn two_opens_of_a_pinned_role_at_once_give_one_task() {
        let (cfg, project) = scratch("pinned");
        let tasks = Tasks::default();
        let launches = std::sync::atomic::AtomicUsize::new(0);
        let launch = |_: &str, place: &Place| {
            assert_eq!(place, &Place::Here, "pinned roles keep their folder");
            let n = launches.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(150));
            Ok(format!("bca-test-pinned-{n}"))
        };
        std::thread::scope(|threads| {
            let a = threads.spawn(|| tasks.open_pinned_via(&cfg, &project, "PM", launch));
            let b = threads.spawn(|| tasks.open_pinned_via(&cfg, &project, "PM", launch));
            a.join().unwrap().unwrap();
            b.join().unwrap().unwrap();
        });
        let file = read(&cfg).unwrap().unwrap();
        assert_eq!(file.tasks.iter().filter(|t| t.project == project).count(), 1, "{:?}", file.tasks);
        let _ = std::fs::remove_dir_all(&cfg.home);
    }
}
