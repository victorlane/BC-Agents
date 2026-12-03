//! Carries a goal run's effects out (sessions, messages, checks, merges) and feeds what happened back to the engine.
//!
//! One driver per run at a time (`driver.lock`): it loops over [`engine::next`] until nothing is due, waiting a while
//! for conversations that must start up or finish a turn before a message can go in. It is started by `bca goal`
//! commands, by the turn-end hook of a goal's conversation (`bca goal turn-ended`, which is a driver itself) and by
//! the desktop app's watcher whenever a run has work due ([`has_work`]). State lives in state.json, so a crash or an
//! app restart loses nothing: claimed work that never reported back is taken up again after `engine::JOB_SECS`.
//!
//! Messages go through the queued-input inbox when the desktop app runs (it delivers them once the input box is
//! free); without the app they are pasted into the conversation's pane once it is waiting for input.

use super::engine::{self, Effect, Event, Run, Seen, SubState, World};
use super::{matcher, plan, store};
use crate::agent::{self, Agent, Kind, Res, now_secs};
use crate::app_session::{self, Config, Place};
use crate::status::Status;
use crate::tmux::Tmux;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A check command's limit.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a driver waits for a conversation to become ready for a message before it leaves it to the next one.
const WAIT: Duration = Duration::from_secs(180);
const TICK: Duration = Duration::from_millis(700);
/// Lines of a check's output kept.
const TAIL_LINES: usize = 20;

/// What `bca goal new` and New Goal ask for.
#[derive(Clone, Debug)]
pub struct NewGoal {
    pub goal: String,
    pub project: PathBuf,
    pub agent: String,
    pub parallel: u32,
    pub budget_turns: u32,
    pub review: bool,
}

/// Records a new run (planning comes next, from the driver). Returns its id.
pub fn create(home: &Path, new: &NewGoal) -> Res<String> {
    create_run(home, new, None)
}

/// Records the run that holds Lead `lead`'s workers: no planner and no review (it starts running and makes its run
/// branch `bca/lead/<slug>` at once), sub-goals added by the Lead as it goes. Returns its id.
pub fn create_for_lead(home: &Path, new: &NewGoal, lead: &str) -> Res<String> {
    create_run(home, new, Some(lead))
}

fn create_run(home: &Path, new: &NewGoal, lead: Option<&str>) -> Res<String> {
    let goal = new.goal.trim();
    if goal.is_empty() {
        return Err("Describe the goal first.".into());
    }
    let project = crate::platform::canonicalize(&new.project).map_err(|e| format!("Project folder {} unusable: {e}", new.project.display()))?;
    if !project.is_dir() {
        return Err(format!("{} is not a folder", project.display()));
    }
    let plain = git(&project, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).is_err();
    let now = now_secs();
    let title = engine::one_line(goal.lines().next().unwrap_or(goal), 60);
    let slug = crate::branch::slug(&title.chars().take(30).collect::<String>());
    let slug = if slug.is_empty() { "goal".to_string() } else { slug };
    std::fs::create_dir_all(store::root(home)).map_err(|e| e.to_string())?;
    let id = store::new_id(home, &slug, now);
    let folder = store::run_dir(home, &id);
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
    let run = Run {
        id: id.clone(),
        title,
        goal: goal.to_string(),
        project: project.to_string_lossy().into_owned(),
        folder: folder.to_string_lossy().into_owned(),
        agent: if new.agent.trim().is_empty() { "claude".into() } else { new.agent.trim().to_string() },
        // Without worktrees, sub-goals would edit the same files at once.
        parallel: if plain { 1 } else { new.parallel.clamp(1, 8) },
        budget_turns: new.budget_turns,
        review: new.review && lead.is_none(),
        state: if lead.is_some() { engine::RunState::Running } else { engine::RunState::Planning },
        pause: None,
        created_at: now,
        planner: None,
        planner_job: None,
        plan_seen: 0,
        plan_error: None,
        check: None,
        final_check: None,
        final_job: None,
        run_branch: None,
        base: None,
        branch_job: None,
        subgoals: Vec::new(),
        outbox: Vec::new(),
        day: engine::day_of(now),
        turns_today: 0,
        pr: None,
        error: None,
        resumed: Default::default(),
        lead: lead.map(str::to_string),
        plain,
    };
    store::save(home, &run)?;
    store::journal(home, &id, &format!("Goal created in {}: {}", run.project, engine::one_line(goal, 300)));
    Ok(id)
}

/// A user action on run `id`, with what it ends at once. The driver does the rest (`kick`).
pub fn act(cfg: &Config, id: &str, action: engine::Action) -> Res<()> {
    feed(cfg, id, Event::User(action))
}

/// Starts a driver for run `id` in the background, as its own process (`bca goal drive <id>`).
pub fn kick(id: &str) {
    crate::checkpoint::spawn_bca(&["goal", "drive", id]);
}

/// Whether the desktop app runs for `home` (it holds `app.lock`); its watcher then delivers queued input.
pub fn app_running(home: &Path) -> bool {
    let Ok(file) = std::fs::OpenOptions::new().write(true).open(home.join("app.lock")) else { return false };
    matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

/// How the run's conversations are doing, from their records and tmux.
pub fn observe(home: &Path, run: &Run, records: &[Agent]) -> World {
    let now = now_secs();
    let panes = Tmux::from_env().pane_snapshot(records).panes;
    let queued = app_running(home);
    let mut names: Vec<&str> = run.subgoals.iter().filter_map(|s| s.agent.as_deref()).collect();
    names.extend(run.planner.as_deref());
    names.extend(run.outbox.iter().map(|o| o.agent.as_str()));
    let agents = names
        .into_iter()
        .filter_map(|name| {
            let record = records.iter().find(|a| a.name == name)?;
            let status = record.effective_status(&panes);
            let waiting = matches!(status, Status::Idle | Status::NeedsReply);
            let inbox = queued && matches!(record.kind, Kind::Claude | Kind::Codex) && status == Status::Running;
            let seen = Seen {
                ready: waiting || inbox,
                exited: status == Status::Exited,
                idle_for: if waiting { now.saturating_sub(record.status_since) } else { 0 },
            };
            Some((name.to_string(), seen))
        })
        .collect();
    let plan_mtime = std::fs::metadata(store::plan_path(home, &run.id))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    World { now, agents, plan_mtime }
}

/// Whether the engine has work due for `run` now.
pub fn has_work(run: &Run, world: &World) -> bool {
    (run.active() || run.state == engine::RunState::Finished) && !engine::next(&mut run.clone(), world).is_empty()
}

/// Applies `event` and carries out what it ends or writes at once.
fn feed(cfg: &Config, id: &str, event: Event) -> Res<()> {
    let effects = store::with_run(&cfg.home, id, |run| engine::apply(run, event, now_secs()))??;
    for effect in effects {
        if let Some(event) = execute(cfg, id, effect) {
            feed(cfg, id, event)?;
        }
    }
    Ok(())
}

/// Drives run `id` until nothing is due (see the module notes). Returns at once when another driver has it.
pub fn drive(cfg: &Config, id: &str) -> Res<()> {
    let home = cfg.home.as_path();
    loop {
        let Some(_lock) = store::try_lock_driver(home, id)? else { return Ok(()) };
        let mut progress = Instant::now();
        loop {
            let snapshot = store::load(home, id)?;
            let world = observe(home, &snapshot, &agent::list().0);
            let effects = store::with_run(home, id, |run| engine::next(run, &world))?;
            if effects.is_empty() {
                let run = store::load(home, id)?;
                let waiting = run.active() && (!run.outbox.is_empty() || run.subgoals.iter().any(|s| s.state == SubState::Starting));
                if waiting && progress.elapsed() < WAIT {
                    std::thread::sleep(TICK);
                    continue;
                }
                break;
            }
            progress = Instant::now();
            // Checks may take minutes: they run side by side, the rest one after another.
            let (slow, quick): (Vec<Effect>, Vec<Effect>) = effects.into_iter().partition(|e| matches!(e, Effect::Check { .. } | Effect::FinalCheck { .. }));
            for effect in quick {
                if let Some(event) = execute(cfg, id, effect) {
                    feed(cfg, id, event)?;
                }
            }
            let events: Vec<Event> = std::thread::scope(|s| {
                let jobs: Vec<_> = slow.into_iter().map(|e| s.spawn(move || execute(cfg, id, e))).collect();
                jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
            });
            for event in events {
                feed(cfg, id, event)?;
            }
        }
        drop(_lock);
        // Work that arrived while this driver was finishing would otherwise wait for the next trigger.
        let run = store::load(home, id)?;
        if !has_work(&run, &observe(home, &run, &agent::list().0)) {
            // A Lead hears about its workers from its own driver.
            if let Some(lead) = &run.lead {
                crate::lead::driver::kick(lead);
            }
            return Ok(());
        }
    }
}

/// A goal conversation's turn ended (`bca goal turn-ended`, from its hook): reads its transcript for the `/goal`
/// verdict, applies it and drives the run on.
pub fn turn_ended(cfg: &Config, agent_name: &str, transcript: Option<&Path>) -> Res<()> {
    let Some(id) = store::run_of_agent(&cfg.home, agent_name) else { return Ok(()) };
    let run = store::load(&cfg.home, &id)?;
    let verdict = match run.subgoals.iter().find(|s| s.agent.as_deref() == Some(agent_name)) {
        Some(sg) if run.has_goal_command() => {
            let path = transcript.map(Path::to_path_buf).or_else(|| claude_transcript(agent_name));
            let condition = sg.sent.clone().unwrap_or_else(|| sg.item.condition.clone());
            path.and_then(|p| matcher::verdict(&matcher::read_tail(&p), &condition))
        }
        _ => None,
    };
    if let Some(v) = &verdict {
        store::journal(&cfg.home, &id, &format!("{agent_name}: transcript verdict {v:?}"));
    }
    feed(cfg, &id, Event::TurnEnded { agent: agent_name.to_string(), verdict })?;
    drive(cfg, &id)
}

/// Where Claude Code keeps a conversation's transcript, when its hook did not say.
pub fn claude_transcript(agent_name: &str) -> Option<PathBuf> {
    let record = agent::load(agent_name).ok()??;
    let session = record.session_id.clone()?;
    if let Some(found) = crate::sandbox::transcript(&agent::bca_home(), &record, &session) {
        return Some(found);
    }
    let path = crate::platform::home_dir()
        .join(".claude/projects")
        .join(crate::checkpoint::claude_project_dir(&record.cwd))
        .join(format!("{session}.jsonl"));
    path.is_file().then_some(path)
}

/// For the agent hook: when conversation `name` works for a goal, hands its turn end to `bca goal turn-ended` in
/// the background. `raw` is the hook's JSON input (Claude's names the transcript).
pub fn spawn_turn_ended(home: &Path, name: &str, raw: &str) {
    if store::run_of_agent(home, name).is_none() {
        return;
    }
    let transcript = serde_json::from_str::<serde_json::Value>(raw).ok().and_then(|v| v["transcript_path"].as_str().map(str::to_string)).unwrap_or_default();
    crate::checkpoint::spawn_bca(&["goal", "turn-ended", name, &transcript]);
}

// ---- Effects ------------------------------------------------------------------------------------------------------

fn execute(cfg: &Config, id: &str, effect: Effect) -> Option<Event> {
    let home = cfg.home.as_path();
    let run = match store::load(home, id) {
        Ok(run) => run,
        Err(e) => {
            store::journal(home, id, &e);
            return None;
        }
    };
    match effect {
        Effect::Journal(line) => {
            store::journal(home, id, &line);
            None
        }
        Effect::StartPlanner => Some(match app_session::create_agent_placed(cfg, &run.agent, &run.project, None, None, &[], &Place::Here) {
            Ok(name) => {
                let _ = store::index_agent(home, &name, id);
                Event::PlannerStarted(name)
            }
            Err(e) => Event::PlannerFailed(e),
        }),
        Effect::ReadPlan => {
            let path = store::plan_path(home, id);
            Some(Event::PlanRead(std::fs::read_to_string(&path).map_err(|e| format!("Could not read {}: {e}", path.display())).and_then(|t| plan::parse(&t))))
        }
        Effect::CreateRunBranch => Some(Event::RunBranch(run_branch(&run))),
        Effect::Start { id: sub } => Some(start(cfg, &run, &sub)),
        Effect::Deliver { agent, text } => Some(match deliver(home, &agent, &text) {
            Ok(()) => Event::Delivered { agent, text },
            Err(error) => Event::DeliverFailed { agent, text, error },
        }),
        Effect::Resume { agent } => {
            if let Err(e) = app_session::resume_agent(cfg, &agent) {
                store::journal(home, id, &format!("Could not resume {agent}: {e}"));
            }
            None
        }
        Effect::Check { id: sub, command } => {
            let cwd = run.subgoals.iter().find(|s| s.item.id == sub).and_then(|s| s.worktree.clone()).unwrap_or_else(|| run.project.clone());
            let (ok, tail) = run_check(Path::new(&cwd), &command);
            Some(Event::Checked { id: sub, ok, tail })
        }
        Effect::Merge { id: sub } => Some(Event::Merged { result: merge(home, &run, &sub), id: sub }),
        Effect::FinalCheck { command } => {
            let (ok, tail) = final_check(&run, &command).unwrap_or_else(|e| (false, e));
            Some(Event::FinalChecked { ok, tail })
        }
        Effect::End { agent } => {
            if let Err(e) = app_session::end_resumable(&agent) {
                store::journal(home, id, &format!("Could not end {agent}: {e}"));
            }
            None
        }
    }
}

fn git(cwd: &Path, args: &[&str]) -> Res<String> {
    crate::workspace::value(cwd, args)
}

/// `bca/goal/<slug>` (`bca/lead/<slug>` for a Lead's workers; or `-2`, …) at the project's current commit; returns it and what it was made from.
fn run_branch(run: &Run) -> Res<(String, String)> {
    let project = Path::new(&run.project);
    let not_git = || format!("{} is not in a Git repository with a commit; goals need one.", run.project);
    let top = git(project, &["rev-parse", "--show-toplevel"]).map_err(|_| not_git())?;
    let top = Path::new(&top);
    let head = git(top, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).map_err(|_| not_git())?;
    let current = git(top, &["branch", "--show-current"]).unwrap_or_default();
    let base = if current.is_empty() { head.clone() } else { current };
    let slug = crate::branch::slug(&run.title.chars().take(30).collect::<String>());
    let prefix = if run.lead.is_some() { "bca/lead" } else { "bca/goal" };
    for n in 1..100 {
        let branch = if n == 1 { format!("{prefix}/{slug}") } else { format!("{prefix}/{slug}-{n}") };
        if git(top, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok() {
            continue;
        }
        git(top, &["branch", &branch, &head])?;
        return Ok((branch, base));
    }
    Err("No free run branch name".into())
}

/// A fresh conversation for sub-goal `sub`, in its own worktree on `bca/<goal>/<sub>` from the run branch.
fn start(cfg: &Config, run: &Run, sub: &str) -> Event {
    let fail = |error: String| Event::StartFailed { id: sub.to_string(), error };
    if run.plain {
        return match app_session::create_agent_placed(cfg, &run.agent, &run.project, None, None, &[], &Place::Here) {
            Ok(agent) => {
                if let Err(e) = store::index_agent(&cfg.home, &agent, &run.id) {
                    store::journal(&cfg.home, &run.id, &format!("Could not index {agent}: {e}"));
                }
                Event::Started { id: sub.to_string(), agent, branch: None, worktree: None }
            }
            Err(e) => fail(e),
        };
    }
    let Some(from) = run.run_branch.as_deref() else { return fail("The run has no branch yet.".into()) };
    let slug = crate::branch::slug(&run.title.chars().take(30).collect::<String>());
    let placed = match crate::branch::place_on(Path::new(&run.project), Some(from), Some(&slug), sub) {
        Ok(Some(placed)) => placed,
        Ok(None) => return fail(format!("{} is not in a Git repository with a commit.", run.project)),
        Err(e) => return fail(e),
    };
    match app_session::create_agent_placed(cfg, &run.agent, &placed.cwd.to_string_lossy(), None, None, &[], &Place::Here) {
        Ok(agent) => {
            if let Err(e) = store::index_agent(&cfg.home, &agent, &run.id) {
                store::journal(&cfg.home, &run.id, &format!("Could not index {agent}: {e}"));
            }
            Event::Started { id: sub.to_string(), agent, branch: Some(placed.branch.clone()), worktree: Some(placed.root.to_string_lossy().into_owned()) }
        }
        Err(e) => {
            crate::branch::unplace(&placed);
            fail(e)
        }
    }
}

/// Sends `text` to conversation `name`: queued for the app when it runs, else pasted into its waiting pane.
pub fn deliver(home: &Path, name: &str, text: &str) -> Res<()> {
    let record = agent::load(name)?.ok_or_else(|| format!("{name} has no record"))?;
    if app_running(home) && matches!(record.kind, Kind::Claude | Kind::Codex) {
        let id = format!("goal-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        return crate::inbox::enqueue(home, &record, &id, text, None, None).map(|_| ());
    }
    if !matches!(record.status, Status::Idle | Status::NeedsReply) {
        return Err(format!("{name} is not waiting for input"));
    }
    let pane = record.pane_id.as_deref().ok_or_else(|| format!("{name} has no pane"))?;
    crate::bridge::send(&Tmux::from_env(), pane, text)
}

/// Runs `command` in `cwd` with [`CHECK_TIMEOUT`]: whether it passed, and the end of its output.
pub fn run_check(cwd: &Path, command: &str) -> (bool, String) {
    let mut cmd = crate::platform::shell(command);
    cmd.current_dir(cwd).stdin(std::process::Stdio::null());
    let limits = crate::subprocess::Limits { timeout: CHECK_TIMEOUT, max_bytes: 1 << 20, own_group: true };
    match crate::subprocess::run(&mut cmd, &limits) {
        Err(e) => (false, format!("Could not run {command}: {e}")),
        Ok(out) if out.timed_out() => (false, format!("{command} took longer than {} s and was stopped", CHECK_TIMEOUT.as_secs())),
        Ok(out) => {
            let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
            let lines: Vec<&str> = text.lines().collect();
            let tail = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
            (out.status.is_some_and(|s| s.success()), tail)
        }
    }
}

/// Commits what the sub-goal left uncommitted, then merges its branch into the run branch through the workspace
/// merge step (with the repository's `bca.check` commands).
fn merge(home: &Path, run: &Run, sub: &str) -> Res<String> {
    let sg = run.subgoals.iter().find(|s| s.item.id == sub).ok_or_else(|| format!("No sub-goal {sub}"))?;
    if run.plain {
        return Ok("its work is in the folder itself (no Git, nothing to merge)".into());
    }
    let (Some(root), Some(branch), Some(into)) = (sg.worktree.as_deref(), sg.branch.as_deref(), run.run_branch.as_deref()) else {
        return Err("The sub-goal has no worktree or branch".into());
    };
    let root = Path::new(root);
    let _merging = store::lock_merges(home)?;
    if !git(root, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty() {
        crate::branch::commit(root, &format!("{}\n\nGoal {}, sub-goal {sub}", sg.item.title.trim(), run.title))?;
    }
    let checks = crate::branch::configured_checks(root);
    let report = crate::workspace::merge_report(root, into, &checks, &[branch.to_string()])?;
    if let Some(c) = report.conflicts.first() {
        return Err(format!("{branch} conflicts with {into} in {}", c.files.join(", ")));
    }
    if let Some(c) = report.check_failed.first() {
        return Err(format!("A merge check failed:\n{}", c.detail));
    }
    if let Some(e) = report.main_error {
        return Err(e);
    }
    Ok(if report.merged.is_empty() { format!("{branch} had nothing new for {into}") } else { format!("merged {branch} into {into}") })
}

/// The goal-level check, in a throwaway detached worktree of the run branch.
fn final_check(run: &Run, command: &str) -> Res<(bool, String)> {
    if run.plain {
        return Ok(run_check(Path::new(&run.project), command));
    }
    let branch = run.run_branch.as_deref().ok_or("The run has no branch")?;
    let top = git(Path::new(&run.project), &["rev-parse", "--show-toplevel"])?;
    let top = Path::new(&top);
    let name = top.file_name().ok_or("The repository folder has no name")?.to_string_lossy().into_owned();
    let dir = top.parent().ok_or("The repository has no parent folder")?.join(format!("{name}-wt")).join(format!("goal-{}-final", run.id));
    let dir_s = dir.to_string_lossy().into_owned();
    if dir.exists() {
        let _ = git(top, &["worktree", "remove", "--force", &dir_s]);
    }
    std::fs::create_dir_all(dir.parent().unwrap_or(top)).map_err(|e| e.to_string())?;
    git(top, &["worktree", "add", "-q", "--detach", &dir_s, branch])?;
    let result = run_check(&dir, command);
    let _ = git(top, &["worktree", "remove", "--force", &dir_s]);
    Ok(result)
}

/// Opens (or finds) the pull request of a finished run's branch into its base.
pub fn open_pr(cfg: &Config, id: &str) -> Res<String> {
    let run = store::load(&cfg.home, id)?;
    if run.state != engine::RunState::Finished {
        return Err("The goal is not finished yet.".into());
    }
    if run.plain {
        return Err(format!("{} is not in Git, so there is no pull request; the work is in the folder itself.", run.project));
    }
    let (Some(branch), Some(base)) = (run.run_branch.as_deref(), run.base.as_deref()) else { return Err("The run has no branch".into()) };
    let top = git(Path::new(&run.project), &["rev-parse", "--show-toplevel"])?;
    let mut body = format!("{}\n\nSub-goals:\n", run.goal.trim());
    for sg in &run.subgoals {
        body.push_str(&format!("- [{}] {}: {}\n", if sg.state == SubState::Done { "x" } else { " " }, sg.item.id, sg.item.title));
    }
    if let Some(c) = &run.final_check {
        body.push_str(&format!("\nFinal check: {}\n", if c.ok { "passed" } else { "failed" }));
    }
    let result = crate::branch::open_pr_for(Path::new(&top), branch, base, &run.title, &body);
    feed(cfg, id, Event::PrOpened(result.clone()))?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goals::engine::SubGoal;
    use crate::goals::plan::PlanItem;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-goal-driver-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::platform::canonicalize(&dir).unwrap()
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn repo(root: &Path) -> PathBuf {
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        sh(&proj, &["init", "-q", "-b", "main"]);
        sh(&proj, &["config", "user.name", "t"]);
        sh(&proj, &["config", "user.email", "t@t"]);
        sh(&proj, &["config", "commit.gpgsign", "false"]);
        std::fs::write(proj.join("shared.txt"), "base\n").unwrap();
        sh(&proj, &["add", "."]);
        sh(&proj, &["commit", "-qm", "start"]);
        proj
    }

    fn new_run(home: &Path, proj: &Path) -> Run {
        let new = NewGoal { goal: "Two parts\nmore words".into(), project: proj.into(), agent: String::new(), parallel: 9, budget_turns: 0, review: true };
        let id = create(home, &new).unwrap();
        let mut run = store::load(home, &id).unwrap();
        assert_eq!((run.title.as_str(), run.agent.as_str(), run.parallel), ("Two parts", "claude", 8));
        let (branch, base) = run_branch(&run).unwrap();
        assert_eq!((branch.as_str(), base.as_str()), ("bca/goal/two-parts", "main"));
        assert_eq!(run_branch(&run).unwrap().0, "bca/goal/two-parts-2", "a taken name gets a number");
        run.run_branch = Some(branch);
        run.base = Some(base);
        for id in ["a", "b"] {
            let placed = crate::branch::place_on(proj, run.run_branch.as_deref(), Some("two-parts"), id).unwrap().unwrap();
            let mut sg = SubGoal::new(PlanItem { id: id.into(), title: id.into(), condition: "c".into(), ..Default::default() });
            sg.branch = Some(placed.branch);
            sg.worktree = Some(placed.root.to_string_lossy().into_owned());
            run.subgoals.push(sg);
        }
        store::save(home, &run).unwrap();
        assert_eq!(store::load(home, &run.id).unwrap(), run, "state.json round trip");
        run
    }

    #[test]
    fn a_folder_outside_git_makes_a_plain_run_of_one_worker() {
        let home = std::env::temp_dir().join(format!("bca-goal-plain-{}", std::process::id()));
        let project = home.join("notes");
        std::fs::create_dir_all(&project).unwrap();
        let new = NewGoal { goal: "Tidy the notes".into(), project: project.clone(), agent: "claude".into(), parallel: 4, budget_turns: 0, review: false };
        let id = create_for_lead(&home, &new, "lead-1").unwrap();
        let run = store::load(&home, &id).unwrap();
        assert!(run.plain);
        assert_eq!(run.parallel, 1);
        assert!(!project.join(".git").exists(), "the folder is left as it is");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn checks_pass_then_merge_and_a_conflict_is_a_failure() {
        let root = temp("merge");
        let (home, proj) = (root.join("home"), repo(&root));
        let run = new_run(&home, &proj);
        let wt = |i: usize| PathBuf::from(run.subgoals[i].worktree.clone().unwrap());
        // a leaves its work uncommitted: BC Agents commits it before merging.
        std::fs::write(wt(0).join("shared.txt"), "from a\n").unwrap();
        std::fs::write(wt(0).join("a.txt"), "a\n").unwrap();
        assert_eq!(run_check(&wt(0), "test -f a.txt && echo fine"), (true, "fine".into()));
        let (ok, tail) = run_check(&wt(0), "seq 1 30; exit 3");
        assert!(!ok);
        assert_eq!(tail.lines().count(), TAIL_LINES);
        assert!(tail.ends_with("30"));
        assert!(merge(&home, &run, "a").unwrap().starts_with("merged bca/two-parts/a"));
        assert_eq!(sh(&proj, &["show", "bca/goal/two-parts:a.txt"]), "a");
        assert_eq!(sh(&proj, &["branch", "--show-current"]), "main");
        // b changed the same line from the old run branch: it conflicts, and nothing moves.
        std::fs::write(wt(1).join("shared.txt"), "from b\n").unwrap();
        let before = sh(&proj, &["rev-parse", "bca/goal/two-parts"]);
        let err = merge(&home, &run, "b").unwrap_err();
        assert!(err.contains("conflicts with bca/goal/two-parts in shared.txt"), "{err}");
        assert_eq!(sh(&proj, &["rev-parse", "bca/goal/two-parts"]), before);
        assert!(final_check(&run, "test -f a.txt").unwrap().0, "the final check sees the run branch");
        assert!(!final_check(&run, "test -f b.txt").unwrap().0);
        assert!(store::read_journal(&home, &run.id).contains("Goal created in"));
        assert_eq!(store::resolve(&home, "two").unwrap(), run.id);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_hook_only_hands_on_goal_conversations() {
        let root = temp("index");
        assert_eq!(store::run_of_agent(&root, "claude-x"), None);
        store::index_agent(&root, "claude-x", "g-1").unwrap();
        assert_eq!(store::run_of_agent(&root, "claude-x").as_deref(), Some("g-1"));
        assert_eq!(store::run_of_agent(&root, "../x"), None);
        assert!(!app_running(&root), "no app.lock: no app");
        let _ = std::fs::remove_dir_all(&root);
    }
}
