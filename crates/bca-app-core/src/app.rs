//! The app's shared state and what the Tauri app's commands did, as plain methods.
//! Methods that touch tmux, a subprocess, transcripts or the disk block; the UI calls them on its background
//! executor. Changes the app notices on its own arrive as [`Event`]s from [`AppCore::bus`].
//!
//! Terminal commands (`pty_*`, `term_attach`) belong to the native terminal (`bca-term`); it takes a pane's input
//! gate from [`AppCore::gates`] around its own writes.

use crate::agents::{self, AgentView, Branches, PendingQuestions};
use crate::bots::{self, Bots};
use crate::config::{self, Config};
use crate::events::{Event, EventBus};
use crate::input::InputGates;
use crate::limits::{self, SlowLimits};
use crate::power::{self, Power};
use crate::search::{self, SearchCache};
use crate::tasks::{self, Changed, Pick, TaskFile, Tasks};
use crate::{clis, daily, gitflow, filepreview, files, goals, layout, models, notify, pm, projects, remote, resources, seen, session, stale, taskgoals};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// Everything the Tauri app kept with `.manage(...)`, shared by the UI and the watcher threads.
pub struct AppCore {
    pub cfg: Arc<Config>,
    pub bus: Arc<EventBus>,
    pub tasks: Arc<Tasks>,
    pub bots: Arc<Bots>,
    pub branches: Arc<Branches>,
    pub pending: Arc<PendingQuestions>,
    pub search: Arc<SearchCache>,
    pub slow_limits: SlowLimits,
    pub power: Arc<Power>,
    pub gates: InputGates,
    pub remote_macs: Arc<remote::RemoteMacs>,
    pub git: Arc<gitflow::GitWatch>,
    pub automations: Arc<crate::automations::Scheduler>,
    /// The agent image build for Isolated mode (one at a time).
    pub image_builder: Arc<crate::isolation::Builder>,
}

fn pick<'a>(model: Option<&'a str>, effort: Option<&'a str>) -> Pick<'a> {
    Pick { model, effort }
}

fn search_sessions(agents: &[bca::agent::Agent]) -> Vec<search::Session<'_>> {
    agents
        .iter()
        .filter_map(|a| Some(search::Session { agent: &a.name, kind: a.kind.as_str(), session_id: a.session_id.as_deref()? }))
        .collect()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl AppCore {
    /// What the Tauri app's `main` did before its window: reads the configuration and exports `BCA_HOME`,
    /// `BCA_SOCKET`, `PATH` and `LANG` (so call it first thing in `main`, before any thread starts), settles the
    /// permission choice, creates the home, qualifies old psmux ids on Windows and records the system language.
    /// No thread is started yet: see [`AppCore::start`].
    pub fn init() -> Self {
        let cfg = config::init();
        // Before anything writes into the home: an existing user's home keeps starting agents as before (`bypass`),
        // a fresh one is marked so the window asks before its first agent (`bca::launch::settle_permissions_in`).
        bca::launch::settle_permissions();
        std::fs::create_dir_all(&cfg.home).unwrap_or_else(|e| panic!("cannot create {}: {e}", cfg.home.display()));
        // Windows: conversations started before pane ids were session-qualified open again (`qualify_legacy_ids`).
        if cfg!(windows) {
            let fixed = bca::app_session::qualify_legacy_ids(&bca::tmux::Tmux::from_env());
            if fixed > 0 {
                eprintln!("bca-app: qualified the psmux ids of {fixed} conversation(s)");
            }
        }
        // Read before the window can start an agent: one new session and the tmux server no longer looks gone.
        let power = Arc::new(Power::new(&cfg.home));
        Self::with_config(cfg, power)
    }

    /// The state around an existing configuration, with nothing read or started (tests, tools).
    pub fn with_config(cfg: Config, power: Arc<Power>) -> Self {
        AppCore {
            cfg: Arc::new(cfg),
            bus: Arc::new(EventBus::new()),
            tasks: Arc::default(),
            bots: Arc::default(),
            branches: Arc::default(),
            pending: Arc::default(),
            search: Arc::default(),
            slow_limits: SlowLimits::default(),
            power,
            gates: InputGates::default(),
            remote_macs: Arc::default(),
            git: Arc::default(),
            automations: Arc::default(),
            image_builder: Arc::default(),
        }
    }

    pub fn subscribe(&self) -> Receiver<Event> {
        self.bus.subscribe()
    }

    /// Starts the watchers (login-shell PATH, keep-awake, agents, limits) and the transcript reader that warms the
    /// search cache and follows Codex's pending questions. Subscribe first to get their first events.
    pub fn start(&self) {
        clis::spawn_shell_read(self.bus.clone(), self.cfg.home.clone());
        // Isolated agents report through spool files; the checkpoints and snapshots they set off run `bca`.
        bca::checkpoint::set_bca_program(std::path::PathBuf::from(&self.cfg.bca_bin));
        bca::sandbox::spawn_ingest(self.cfg.home.clone());
        power::spawn_watcher(self.power.clone(), self.bus.clone());
        agents::spawn_watcher(self.cfg.clone(), self.branches.clone(), self.pending.clone(), self.gates.clone(), self.bus.clone());
        limits::spawn_watcher(self.cfg.clone(), self.slow_limits.clone(), self.bus.clone());
        // Automations and custom bots run while the app runs (`automations`).
        crate::automations::spawn(self.cfg.clone(), self.git.clone(), self.automations.clone(), self.bus.clone());
        // Other machines' checkpoints, kept here so their conversations can continue after a machine goes away.
        crate::fleet::spawn_sync(self.cfg.home.clone());
        // Tailnet access left on needs its gateway running, or other machines find nothing (Serve answers 502):
        // after an update or a reboot without start at login it would stay down.
        {
            let home = self.cfg.home.clone();
            std::thread::spawn(move || crate::fleet::keep_tailnet_gateway(&home));
        }
        // Project memory's built-in server, so it is ready before the first agent starts.
        if let Err(e) = bca::hindsight::ensure_builtin(&self.cfg.home) {
            eprintln!("bca-app: {e}");
        }
        // The quiet update check: at launch, then whenever it is due again while the app stays open.
        {
            let (bus, home) = (self.bus.clone(), self.cfg.home.clone());
            std::thread::spawn(move || loop {
                if crate::update::background_due(&home)
                    && let Ok(Some(available)) = crate::update::check()
                {
                    bus.emit(Event::UpdateAvailable(available));
                }
                std::thread::sleep(std::time::Duration::from_secs(10 * 60));
            });
        }
        // After a restart nothing is reopened here: a conversation comes back when it is opened.
        let (cache, pending) = (self.search.clone(), self.pending.clone());
        std::thread::spawn(move || {
            // Read the open conversations once now, so the first search does not wait (about a second for 150 MB).
            let agents = bca::agent::list().0;
            cache.warm(&search_sessions(&agents));
            // Async question tools can be answered without changing the agent's running status.
            loop {
                let agents = bca::agent::list().0;
                let sessions: Vec<_> = agents
                    .iter()
                    .filter_map(|agent| {
                        if agent.kind != bca::agent::Kind::Codex || agent.status == bca::status::Status::Exited {
                            return None;
                        }
                        Some(search::Session { agent: &agent.name, kind: "codex", session_id: agent.session_id.as_deref()? })
                    })
                    .collect();
                let found = cache.pending_questions(&sessions);
                pending.replace(&agents, found);
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    // ---- Agents -------------------------------------------------------------------------------------------------

    pub fn agents_list(&self) -> Vec<AgentView> {
        agents::snapshot(&self.branches, &self.pending)
    }

    /// The window title for `waiting` agents that need the user (the Tauri app's `set_attention`).
    pub fn window_title(&self, waiting: usize) -> String {
        agents::window_title(waiting)
    }

    pub fn agent_new(&self, kind: &str, cwd: &str) -> Result<String, String> {
        session::create_offered_agent(&self.cfg, kind, cwd, None, None)
    }

    /// Ends the agent and takes it off its task.
    pub fn agent_kill(&self, name: &str) -> Result<TaskFile, String> {
        self.tasks.kill_agent(&self.cfg, name)
    }

    /// The user's own name for an agent (its tab); blank goes back to the conversation topic.
    pub fn agent_rename(&self, name: &str, label: &str) -> Result<(), String> {
        bca::agent::check_name(name)?;
        let _lock = bca::agent::lock()?;
        let mut record = bca::agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
        let label = label.trim();
        record.label = (!label.is_empty()).then(|| label.to_string());
        bca::agent::save(&record)
    }

    pub fn agent_resume(&self, name: &str) -> Result<(), String> {
        bca::agent::check_name(name)?;
        session::resume_agent(&self.cfg, name)
    }

    pub fn agent_retry(&self, name: &str) -> Result<(), String> {
        bca::agent::check_name(name)?;
        session::retry_agent(&self.cfg, name)
    }

    /// Why `name` ended right after it started; `None` when it did not (or its dead pane is gone).
    pub fn agent_launch_failure(&self, name: &str) -> Result<Option<bca::launch_failure::LaunchFailure>, String> {
        bca::agent::check_name(name)?;
        let Some(record) = bca::agent::load(name)? else { return Ok(None) };
        Ok(bca::launch_failure::check(&bca::tmux::Tmux::from_env(), &record))
    }

    pub fn agent_reveal(&self, name: &str) -> Result<(), String> {
        bca::agent::check_name(name)?;
        let record = bca::agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
        session::reveal(&record.cwd)
    }

    pub fn agent_reorder(&self, task: &str, names: &[String]) -> Result<TaskFile, String> {
        names.iter().try_for_each(|name| bca::agent::check_name(name))?;
        self.tasks.reorder_agents(&self.cfg, task, names)
    }

    /// Shift+Enter into the agent's pane, under its input gate.
    pub fn term_shift_enter(&self, name: &str) -> Result<(), String> {
        bca::agent::check_name(name)?;
        let record = bca::agent::load(name)?.ok_or("conversation not found")?;
        let pane = record.pane_id.ok_or("conversation has no pane")?;
        self.gates.serialize_input(&pane, || session::send_shift_enter(name)).and_then(|sent| sent)
    }

    /// Leaves tmux's scroll (copy) mode in the agent's pane.
    pub fn term_leave_scroll(&self, name: &str) -> Result<(), String> {
        bca::agent::check_name(name)?;
        session::leave_scroll(name)
    }

    // ---- Tasks and projects -------------------------------------------------------------------------------------

    pub fn tasks_load(&self) -> Result<TaskFile, String> {
        self.tasks.load(&self.cfg)
    }

    /// `name` may be empty (the task is then called "Task N").
    /// `worktree`: the task's agents work in worktrees and branches of their own (in a Git project). A project that
    /// was removed from the sidebar comes back, with its suspended tasks.
    pub fn task_new(&self, project: &str, name: &str, kind: &str, model: Option<&str>, effort: Option<&str>, worktree: bool) -> Result<Changed, String> {
        let changed = self.tasks.create(&self.cfg, project, name, kind, pick(model, effort), worktree)?;
        let made = changed.file.current.as_ref().and_then(|id| changed.file.tasks.iter().find(|t| &t.id == id));
        if let Some(path) = made.map(|t| t.project.as_str())
            && projects::load(&self.cfg.home).entry(path).is_some_and(|e| e.hidden)
        {
            self.projects_update(|p| p.hide(path, false))?;
        }
        Ok(changed)
    }

    /// `task_new`, its agents running where `sandbox` says. An isolated task builds the agent image first when it
    /// is missing (minutes; progress in `image_build_state`). Blocking: run it off the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub fn task_new_in(&self, project: &str, name: &str, kind: &str, model: Option<&str>, effort: Option<&str>, worktree: bool, sandbox: bca::sandbox::Sandbox) -> Result<Changed, String> {
        if sandbox == bca::sandbox::Sandbox::Host {
            return self.task_new(project, name, kind, model, effort, worktree);
        }
        if let Some(problem) = bca::sandbox::docker_state().problem {
            return Err(problem);
        }
        self.image_builder.ensure()?;
        self.tasks.create_in(&self.cfg, project, name, kind, pick(model, effort), worktree, sandbox)
    }

    // ---- Isolated mode -------------------------------------------------------------------------------------------

    /// Docker and the agent image, for the Setup Checklist. Blocking.
    pub fn isolation_status(&self) -> crate::isolation::Status {
        crate::isolation::status()
    }

    /// Starts building the agent image in the background.
    pub fn image_build_start(&self) {
        self.image_builder.start();
    }

    pub fn image_build_state(&self) -> crate::isolation::Build {
        self.image_builder.state()
    }

    /// Where new tasks in `project` run by default.
    pub fn project_sandbox(&self, project: &str) -> bca::sandbox::Sandbox {
        crate::isolation::project_default(&self.cfg, project)
    }

    pub fn project_set_sandbox(&self, project: &str, sandbox: bca::sandbox::Sandbox) -> Result<(), String> {
        self.projects_update(|p| p.set_sandbox(project, sandbox)).map(|_| ())
    }

    /// A terminal tab signing `kind` in inside a container with `project`'s home volume. Blocking.
    pub fn isolation_sign_in(&self, project: &str, kind: &str) -> Result<Changed, String> {
        crate::isolation::sign_in(&self.cfg, &self.tasks, project, kind)
    }

    pub fn task_set_auto_feedback(&self, id: &str, on: bool) -> Result<TaskFile, String> {
        self.tasks.set_auto_feedback(&self.cfg, id, on)
    }

    // ---- Branches ------------------------------------------------------------------------------------------------

    /// Every conversation's branch, and with `prs` its pull request and CI (see `gitflow::GitWatch::refresh`).
    pub fn git_refresh(&self, prs: bool) -> gitflow::Snapshot {
        self.git.refresh(&self.cfg, &self.tasks, prs)
    }

    /// The commit message offered for conversation `name`'s changes.
    pub fn git_draft(&self, name: &str) -> Result<String, String> {
        let record = bca::agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
        bca::branch::draft_message(Path::new(&record.cwd))
    }

    pub fn git_act(&self, name: &str, action: &gitflow::Action) -> Result<String, String> {
        self.git.act(&self.cfg, &self.tasks, name, action)
    }

    pub fn task_add_agent(&self, id: &str, kind: &str, model: Option<&str>, effort: Option<&str>) -> Result<Changed, String> {
        self.tasks.add_agent(&self.cfg, id, kind, pick(model, effort))
    }

    pub fn task_rename(&self, id: &str, name: &str) -> Result<TaskFile, String> {
        self.tasks.rename(&self.cfg, id, name)
    }

    pub fn task_set_current(&self, id: &str) -> Result<TaskFile, String> {
        self.tasks.set_current(&self.cfg, id)
    }

    pub fn task_move_agent(&self, name: &str, to_id: &str) -> Result<TaskFile, String> {
        self.tasks.move_agent(&self.cfg, name, to_id)
    }

    /// A conversation dropped on a folder without tasks: a new task there takes it over.
    pub fn task_new_with_agent(&self, project: &str, name: &str) -> Result<TaskFile, String> {
        self.tasks.create_with_agent(&self.cfg, project, name)
    }

    pub fn task_delete(&self, id: &str) -> Result<TaskFile, String> {
        self.tasks.delete(&self.cfg, id)
    }

    /// Ends the task's conversations so they can be picked up later, and marks it suspended (`Tasks::suspend`).
    /// Blocking (seconds per conversation): run it off the UI thread.
    pub fn task_suspend(&self, id: &str) -> Result<TaskFile, String> {
        self.tasks.suspend(&self.cfg, id)
    }

    /// Clears the task's suspended mark; its conversations resume as each is opened.
    pub fn task_resume(&self, id: &str) -> Result<TaskFile, String> {
        self.tasks.set_suspended(&self.cfg, id, false)
    }

    /// Remove Project: suspends every task of `path`, then takes the project off the sidebar (as Hide). Its files are
    /// not touched; a new task there brings it back (`task_new`). Blocking, as `task_suspend`.
    pub fn project_remove(&self, path: &str) -> Result<TaskFile, String> {
        let file = self.tasks.suspend_project(&self.cfg, path)?;
        self.projects_update(|p| p.hide(path, true))?;
        Ok(file)
    }

    pub fn project_reorder(&self, paths: &[String]) -> Result<TaskFile, String> {
        self.tasks.reorder_projects(&self.cfg, paths)
    }

    pub fn task_reorder(&self, project: &str, ids: &[String]) -> Result<TaskFile, String> {
        self.tasks.reorder_tasks(&self.cfg, project, ids)
    }

    fn task_file(&self) -> Result<TaskFile, String> {
        Ok(tasks::read(&self.cfg)?.unwrap_or_default())
    }

    /// The project list's sections (see [`projects`]): the projects of the tasks plus `picked`, with what
    /// `projects.json` says about them.
    pub fn project_sections(&self, picked: &[String]) -> Result<projects::Sections, String> {
        let file = self.tasks_load()?;
        let mut from_tasks: Vec<String> = file.project_order.clone();
        for task in &file.tasks {
            if !from_tasks.contains(&task.project) {
                from_tasks.push(task.project.clone());
            }
        }
        Ok(projects::load(&self.cfg.home).sections(&from_tasks, picked, now_secs()))
    }

    /// Changes `projects.json` with `change` and saves it.
    pub fn projects_update(&self, change: impl FnOnce(&mut projects::Projects)) -> Result<projects::Projects, String> {
        let mut list = projects::load(&self.cfg.home);
        change(&mut list);
        projects::save(&self.cfg.home, &list)?;
        Ok(list)
    }

    /// Notes that the project was opened now (for frecency and the recent section).
    pub fn project_opened(&self, path: &str) -> Result<(), String> {
        self.projects_update(|p| p.record_open(path, now_secs())).map(|_| ())
    }

    /// The guide's scan of the home folder for projects (about two seconds at most).
    pub fn projects_scan(&self, protected: bool) -> crate::projectscan::ScanResult {
        crate::projectscan::projects_scan(protected)
    }

    /// Recently used directories that still exist.
    pub fn recent_dirs(&self) -> Result<Vec<String>, String> {
        Ok(bca::menu::load_recent()?.into_iter().filter(|d| Path::new(d).is_dir()).collect())
    }

    // ---- Task goals ---------------------------------------------------------------------------------------------

    /// Each task's goal file, by task id.
    pub fn task_goals_get(&self) -> Result<BTreeMap<String, taskgoals::TaskGoal>, String> {
        Ok(taskgoals::read_all(&self.cfg.home, &self.task_file()?))
    }

    /// Each task's latest sign-off (`bca sign`) as one line, or why its history cannot be read, by task id; tasks
    /// without sign-offs are left out.
    pub fn task_signoffs(&self) -> Result<BTreeMap<String, String>, String> {
        let file = self.task_file()?;
        Ok(file.tasks.iter().filter_map(|t| bca::sign::latest(&self.cfg.home, &t.id).map(|line| (t.id.clone(), line))).collect())
    }

    pub fn task_goal_save(&self, id: &str, expected: &str, text: &str) -> Result<taskgoals::Saved, String> {
        taskgoals::save(&self.cfg, &self.task_file()?, id, expected, text)
    }

    fn live_records() -> (Vec<bca::agent::Agent>, bca::tmux::Tmux) {
        let (mut records, _) = bca::agent::list();
        let tmux = bca::tmux::Tmux::from_env();
        let panes = tmux.panes();
        for record in &mut records {
            record.status = record.effective_status(&panes);
        }
        (records, tmux)
    }

    /// Queues a message to the task's conversations: `draft` asks one of them to write the file, otherwise all are
    /// told where it is.
    pub fn task_goal_tell(&self, id: &str, draft: bool) -> Result<taskgoals::Told, String> {
        let (records, tmux) = Self::live_records();
        taskgoals::tell(&self.cfg, &self.task_file()?, id, draft, &records, &tmux, &self.gates)
    }

    /// Gives the task's `index`th checklist line (shown as `text`) to the conversation `agent`.
    pub fn task_goal_assign(&self, id: &str, index: usize, text: &str, agent: &str) -> Result<taskgoals::Assigned, String> {
        let (records, tmux) = Self::live_records();
        taskgoals::assign(&self.cfg, &self.task_file()?, id, index, text, agent, &records, &tmux, &self.gates)
    }

    // ---- Bots, project manager, daily ----------------------------------------------------------------------------

    pub fn bot_list(&self) -> Result<Vec<bots::ResidentBot>, String> {
        self.bots.list(&self.cfg)
    }

    pub fn bot_join(&self, id: &str) -> Result<Vec<bots::ResidentBot>, String> {
        self.bots.join(&self.cfg, id)
    }

    pub fn bot_leave(&self, id: &str) -> Result<Vec<bots::ResidentBot>, String> {
        self.bots.leave(&self.cfg, id)
    }

    pub fn bot_save(&self, id: &str, profile: bots::Profile) -> Result<Vec<bots::ResidentBot>, String> {
        self.bots.save(&self.cfg, id, profile)
    }

    pub fn bot_open(&self, id: &str, kind: &str, model: Option<&str>, effort: Option<&str>) -> Result<Changed, String> {
        self.bots.open(&self.cfg, id, |bot| self.tasks.open_pinned(&self.cfg, &bot.dir, &bot.name, kind, pick(model, effort)))
    }

    /// The project manager's folder (its task is the one whose project is this folder).
    pub fn pm_dir(&self) -> Result<String, String> {
        pm::ensure_dir(&self.cfg)
    }

    /// The project manager's task with an agent in it, started the first time and again after it was ended.
    pub fn pm_open(&self, kind: &str, model: Option<&str>, effort: Option<&str>) -> Result<Changed, String> {
        pm::require_cli(&self.cfg)?;
        let dir = pm::ensure_dir(&self.cfg)?;
        self.tasks.open_pinned(&self.cfg, &dir, pm::TASK_NAME, kind, pick(model, effort))
    }

    pub fn daily_dir(&self) -> Result<String, String> {
        daily::ensure_dir(&self.cfg)
    }

    pub fn daily_open(&self, kind: &str, model: Option<&str>, effort: Option<&str>) -> Result<Changed, String> {
        let dir = daily::ensure_dir(&self.cfg)?;
        self.tasks.open_pinned(&self.cfg, &dir, daily::TASK_NAME, kind, pick(model, effort))
    }

    /// The folder's task's first conversation (a pinned role's or a bot's), if one is running there.
    pub fn agent_in(&self, dir: &str) -> Option<String> {
        let file = self.tasks_load().ok()?;
        file.tasks.iter().find(|t| t.project == dir).and_then(|t| t.agents.first().cloned())
    }

    /// Asks the daily analysis conversation for `date`'s analysis (queued until it is free).
    pub fn daily_request(&self, date: &str) -> Result<String, String> {
        let dir = daily::ensure_dir(&self.cfg)?;
        let name = self.agent_in(&dir).ok_or_else(|| "Open Daily Analysis first".to_string())?;
        let (records, _) = Self::live_records();
        let agent = records.iter().find(|r| r.name == name).ok_or_else(|| format!("{name} has no record"))?;
        daily::request(&self.cfg, agent, date)?;
        Ok(name)
    }

    // ---- Remote access ------------------------------------------------------------------------------------------

    /// This computer as a remote host. Blocks on the component (run off the UI thread).
    pub fn remote_status(&self) -> Result<remote::Status, String> {
        remote::status()
    }

    pub fn remote_start(&self) -> Result<remote::Status, String> {
        remote::start()
    }

    pub fn remote_stop(&self) -> Result<remote::Status, String> {
        remote::stop()
    }

    pub fn remote_configure(&self, relay: &str, token: &str) -> Result<(), String> {
        remote::configure(relay, token)
    }

    pub fn remote_pair(&self) -> Result<remote::Pair, String> {
        remote::pair()
    }

    pub fn remote_approve(&self, id: &str) -> Result<(), String> {
        remote::approve(id)
    }

    pub fn remote_deny(&self, id: &str) -> Result<(), String> {
        remote::deny(id)
    }

    /// Conversations from other machines that can continue here (their pulled checkpoints), newest first.
    pub fn fleet_resumable(&self) -> Vec<crate::fleet::Resumable> {
        crate::fleet::resumable(&self.cfg.home)
    }

    /// Continues `from` on this computer: restores its checkpoint into `checkout` (or a checkout of the same
    /// repository among this computer's projects) as a new worktree, and starts the agent on that conversation in a
    /// new task. Only a person starts this.
    pub fn fleet_resume_here(&self, from: &crate::fleet::Resumable, checkout: Option<&std::path::Path>) -> Result<Changed, String> {
        let checkout = match checkout {
            Some(path) => path.to_path_buf(),
            None => from
                .meta
                .origin
                .as_deref()
                .and_then(|origin| crate::fleet::local_checkout(&self.cfg.home, origin))
                .ok_or_else(|| format!("No checkout of {} on this computer: clone it, add it as a project, then resume again.", from.meta.origin.as_deref().unwrap_or("this project")))?,
        };
        let restored = bca::checkpoint::restore(&from.dir, &checkout, &bca::platform::home_dir())?;
        let extra = restored.session_id.as_deref().map(|s| crate::fleet::resume_words(from.meta.kind, s)).unwrap_or_default();
        let name = format!("{} (from {})", checkout.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), from.machine);
        self.tasks.create_resumed(
            &self.cfg,
            &restored.cwd.to_string_lossy(),
            &name,
            from.meta.kind.as_str(),
            pick(from.meta.model.as_deref(), from.meta.effort.as_deref()),
            &extra,
        )
    }

    pub fn remote_revoke(&self, id: &str) -> Result<(), String> {
        remote::revoke(id)
    }

    pub fn remote_autostart(&self, enabled: bool) -> Result<remote::Status, String> {
        remote::autostart(enabled)
    }

    /// Computers this one has paired with to control.
    pub fn remote_macs_load(&self) -> Result<Vec<remote::RemoteMac>, String> {
        self.remote_macs.load(&self.cfg.home)
    }

    pub fn remote_macs_save(&self, mac: remote::RemoteMac) -> Result<(), String> {
        self.remote_macs.save(&self.cfg.home, mac)
    }

    pub fn remote_macs_forget(&self, relay: &str, host: &str) -> Result<(), String> {
        self.remote_macs.forget(&self.cfg.home, relay, host)
    }

    // ---- Reading: goals, search, resources, models, limits ------------------------------------------------------

    /// Progress page (GOALS.md files and where each agent works). Reads transcripts.
    pub fn goals_get(&self) -> goals::Goals {
        let (agents, _) = bca::agent::list();
        let places: Vec<goals::AgentWhere> = agents
            .iter()
            .map(|a| goals::AgentWhere { name: &a.name, kind: a.kind.as_str(), cwd: &a.cwd, session_id: a.session_id.as_deref() })
            .collect();
        goals::collect(&places)
    }

    /// The live agents whose conversations mention `query`. Reads transcripts.
    pub fn search_conversations(&self, query: &str) -> Vec<search::Hit> {
        let agents = bca::agent::list().0;
        self.search.search(&search_sessions(&agents), query)
    }

    /// The requested Codex session's file labels, from the incremental transcript cache.
    pub fn codex_file_link_labels(&self, name: &str, session_id: &str) -> Result<Vec<search::CodexFileLink>, String> {
        bca::agent::check_name(name)?;
        let record = bca::agent::load(name)?.ok_or("conversation not found")?;
        if record.kind != bca::agent::Kind::Codex || record.session_id.as_deref() != Some(session_id) {
            return Err("conversation changed".to_string());
        }
        let session = search::Session { agent: name, kind: "codex", session_id };
        Ok(self.search.codex_file_link_labels(&session))
    }

    /// Memory per live agent and for the machine.
    pub fn resources_get(&self) -> resources::Resources {
        resources::collect()
    }

    /// Models each agent CLI offers here. Starts CLIs briefly.
    pub fn models_list(&self) -> Vec<models::AgentModels> {
        models::collect(&self.cfg.home.join("model-probe"))
    }

    /// Plan limits; later changes arrive as [`Event::Limits`]. Shares the watcher's Codex cache.
    pub fn limits_get(&self) -> limits::Limits {
        limits::collect(&self.cfg, &mut self.slow_limits.codex_cache(), &self.slow_limits)
    }

    pub fn limits_refresh(&self) {
        self.slow_limits.refresh.request();
    }

    // ---- Keep awake ---------------------------------------------------------------------------------------------

    pub fn power_get(&self) -> Result<power::Status, String> {
        self.power.get()
    }

    pub fn power_set(&self, mode: power::Mode) -> Result<power::Status, String> {
        self.power.set(mode)
    }

    pub fn power_timer(&self, minutes: Option<u32>) -> Result<power::Status, String> {
        self.power.timer(minutes)
    }

    pub fn power_lid(&self, enabled: bool) -> Result<power::Status, String> {
        self.power.set_lid(enabled)
    }

    /// Agent CLIs found on the sessions' PATH, with their install and sign-in commands.
    pub fn clis_report(&self) -> clis::Report {
        clis::report()
    }

    /// A setup checklist action (`install`, `login`, `browser`, `node`…) for agent `kind`, run visibly in a terminal
    /// tab; returns the task file and the tab's conversation to open.
    pub fn setup_run(&self, kind: &str, action: &str, task: Option<String>, label: &str) -> Result<Changed, String> {
        crate::setup::setup_run(&self.cfg, &self.tasks, kind, action, task, label)
    }

    pub fn power_lid_setup(&self) -> Result<power::Status, String> {
        self.power.authorize_lid()
    }

    // ---- Settings -----------------------------------------------------------------------------------------------

    /// How new and resumed agents start: "bypass" or "own".
    pub fn permissions_get(&self) -> bca::launch::Permissions {
        bca::launch::permissions()
    }

    /// `false` only on a fresh install that has not answered: the window asks before the first agent starts.
    pub fn permissions_chosen(&self) -> bool {
        bca::launch::settle_permissions().is_some()
    }

    pub fn permissions_set(&self, mode: bca::launch::Permissions) -> Result<(), String> {
        bca::launch::save_permissions(mode)
    }

    pub fn guide_done_get(&self) -> bool {
        bca::launch::guide_done()
    }

    pub fn guide_done_set(&self) -> Result<(), String> {
        bca::launch::save_guide_done()
    }

    /// `None` before the first start of this version.
    pub fn seen_load(&self) -> Result<Option<seen::Seen>, String> {
        seen::load(&self.cfg)
    }

    pub fn seen_save(&self, seen: &seen::Seen) -> Result<(), String> {
        seen::save(&self.cfg, seen)
    }

    pub fn layout_save(&self, task_id: &str, json: &str) -> Result<(), String> {
        layout::save(&self.cfg, task_id, json)
    }

    pub fn layout_load(&self, task_id: &str) -> Result<Option<String>, String> {
        layout::load(&self.cfg, task_id)
    }

    pub fn app_name(&self) -> &'static str {
        config::app_name()
    }

    // ---- Notifications ------------------------------------------------------------------------------------------

    /// A notification for an agent that needs the user; a click comes back as [`Event::NotifyJump`].
    pub fn notify_send(&self, agent: String, title: String, body: String) -> Result<(), String> {
        notify::send(agent, title, body, notify::Handlers::bus(self.bus.clone()))
    }

    pub fn notify_remove(&self, agents: &[String]) {
        notify::remove(agents)
    }

    // ---- Files ----------------------------------------------------------------------------------------------------

    pub fn path_reveal(&self, path: &str) -> Result<(), String> {
        session::reveal(path)
    }

    /// Which of the paths written in a terminal exist; relative ones are taken from the agent's directory.
    pub fn paths_resolve(&self, paths: &[String], cwd: &str) -> Vec<Option<files::Resolved>> {
        let home = bca::platform::home_dir().to_string_lossy().into_owned();
        paths.iter().take(64).map(|p| files::resolve(p, cwd, &home)).collect()
    }

    pub fn path_open(&self, target: &str) -> Result<(), String> {
        files::open(target)
    }

    /// Up to 30 MB.
    pub fn file_read(&self, path: &str) -> Result<Vec<u8>, String> {
        files::read(path)
    }

    pub fn docx_preview(&self, path: &str) -> Result<String, String> {
        files::docx_preview(path)
    }

    /// What a native file tab shows for `path`.
    pub fn file_preview(&self, path: &str) -> Result<filepreview::Preview, String> {
        filepreview::load(path)
    }

    pub fn file_save(&self, path: &str, expected: &str, text: &str) -> Result<(), String> {
        files::save_markdown(path, expected, text)
    }

    /// Saves a dropped file's bytes under `<home>/drops`; answers its path.
    pub fn drop_save(&self, name: &str, bytes: &[u8]) -> Result<String, String> {
        files::save_drop(&self.cfg.home.join("drops"), name, bytes, now_secs())
    }

    pub fn clipboard_write(&self, text: &str) -> Result<(), String> {
        bca::platform::set_clipboard(text)
    }

    // ---- Health -------------------------------------------------------------------------------------------------

    /// Hooks and the project manager run `cfg.bca_bin`; `None` when it runs and matches this build.
    pub fn cli_mismatch(&self) -> Option<String> {
        let bin = &self.cfg.bca_bin;
        if !bca::clis::bca_usable(bin) {
            return Some(pm::NO_CLI.into());
        }
        cli_notice(bin, cli_version(bin))
    }

    /// Run once at launch: cleans up after an update that changed the signing certificate and says whether the
    /// chats' terminal server still runs under the old signature.
    pub fn stale_terminal_check(&self) -> Option<stale::Notice> {
        stale::sweep(&self.cfg.home, &self.cfg.socket)
    }

    pub fn stale_terminal_restart(&self) -> Result<(), String> {
        stale::restart_terminal_server(&self.cfg.home, &self.cfg.socket)
    }

    pub fn stale_terminal_dismiss(&self) {
        stale::forget_old_terminal_server(&self.cfg.home);
    }

    pub fn jev_log_tail(&self) -> Option<String> {
        crate::jev::log_tail()
    }
}

/// What to tell the user when the CLI the hooks call is not this app's match, given what `<bin> version` said.
/// A CLI from before the command existed fails it, which is a mismatch too.
pub fn cli_notice(bin: &str, reported: std::io::Result<std::process::Output>) -> Option<String> {
    const FIX: &str = "Replace it with bin/bca from the same package as the app, or drag BC Agents.app from the package into Applications again (the app carries its own command line), then reopen BC Agents.";
    match reported {
        Ok(out) if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == bca::SOURCE => None,
        Ok(_) => Some(format!("The command line {bin} is not the same version as this app: conversation status, alerts and the Project Manager may go wrong. {FIX}")),
        Err(e) => Some(format!("The command line {bin} does not run ({e}): conversation status will not update, there will be no alerts, and the Project Manager cannot open. {FIX}")),
    }
}

/// `<bin> version`, given at most 10 s: a CLI that hangs reads as one that does not run.
fn cli_version(bin: &str) -> std::io::Result<std::process::Output> {
    let limits = bca::subprocess::Limits { timeout: Duration::from_secs(10), max_bytes: 4096, own_group: true };
    let out = bca::subprocess::run(bca::platform::command(bin).arg("version").stdin(Stdio::null()), &limits)?;
    let status = out.status.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer within 10 s"))?;
    Ok(std::process::Output { status, stdout: out.stdout, stderr: out.stderr })
}

#[cfg(test)]
mod tests {
    use super::cli_notice;
    use std::process::Command;

    #[test]
    #[cfg_attr(windows, ignore = "uses the POSIX echo and false programs")]
    fn only_a_cli_built_from_this_source_passes_without_a_notice() {
        assert_eq!(cli_notice("bca", bca::platform::command("echo").arg(bca::SOURCE).output()), None);
        let other = cli_notice("/x/bca", bca::platform::command("echo").arg("0000000000000000").output()).unwrap();
        assert!(other.contains("/x/bca") && other.contains("not the same version"));
        // A CLI from before `version` existed rejects the command.
        assert!(cli_notice("bca", bca::platform::command("false").output()).unwrap().contains("not the same version"));
        assert!(cli_notice("/no/such/bca", bca::platform::command("/no/such/bca").output()).unwrap().contains("does not run"));
    }

    #[test]
    fn a_cli_that_does_not_run_gets_a_notice() {
        let missing = bca::platform::command("/no/such/bca-app-core-cli").output();
        assert!(cli_notice("/no/such/bca", missing).unwrap().contains("does not run"));
    }
}
