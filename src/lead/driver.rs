//! Carries a Lead's effects out (shifts, messages, its workers' Goals run, CI and task source readings) and feeds
//! what happened back to the engine. One driver per Lead at a time (`driver.lock`). It is started by `bca lead`
//! commands, by the turn-end hook of the Lead's conversation (`bca lead turn-ended`), by the turn-end hook of its
//! workers (through the Goals driver) and by the desktop app's agent watcher whenever the Lead has work due
//! ([`has_work`]), which is what makes check-ins, CI and task source readings and the budget's next day happen.

use super::engine::{self, Action, Effect, Event, Lead, LeadState, Rules, Seen, SourceRef, World};
use super::store;
use crate::agent::{self, Agent, Kind, Res, now_secs};
use crate::app_session::{self, Config};
use crate::goals;
use crate::status::Status;
use crate::tmux::Tmux;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a driver waits for the Lead's conversation to take a message before it leaves it to the next trigger.
const WAIT: Duration = Duration::from_secs(180);
const TICK: Duration = Duration::from_millis(700);

/// What `bca lead start` and Start Lead ask for.
#[derive(Clone, Debug)]
pub struct NewLead {
    pub goal: String,
    pub project: PathBuf,
    pub agent: String,
    /// `local` (this computer); other machines are not supported yet.
    pub machine: String,
    pub source: Option<SourceRef>,
    pub rules: Rules,
}

/// Records a new Lead and the Goals run that will hold its workers. Its first shift starts from the driver.
pub fn create(home: &Path, new: &NewLead) -> Res<String> {
    let goal = new.goal.trim();
    if goal.is_empty() {
        return Err("Describe the goal first, or pick a task source item or milestone.".into());
    }
    if new.machine != "local" {
        return Err("Leads run on this computer for now; starting one on another machine is coming.".into());
    }
    let agent = if new.agent.trim().is_empty() { "claude".to_string() } else { new.agent.trim().to_string() };
    if !matches!(Kind::of_command(&agent), Kind::Claude | Kind::Codex) {
        return Err("A Lead runs on Claude Code or Codex (BC Agents delivers its messages through their input).".into());
    }
    let project = new.project.canonicalize().map_err(|e| format!("Project folder {} unusable: {e}", new.project.display()))?;
    crate::workspace::value(&project, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .map_err(|_| format!("{} is not in a Git repository with a commit; a Lead needs one.", project.display()))?;
    let now = now_secs();
    let title = goals::engine::one_line(goal.lines().next().unwrap_or(goal), 60);
    let slug = crate::branch::slug(&title.chars().take(30).collect::<String>());
    let slug = if slug.is_empty() { "lead".to_string() } else { slug };
    std::fs::create_dir_all(store::root(home)).map_err(|e| e.to_string())?;
    let id = goals::store::new_id_in(&store::root(home), &slug, now);
    let folder = store::dir(home, &id);
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
    let workers = goals::driver::NewGoal {
        goal: goal.to_string(),
        project: project.clone(),
        agent: agent.clone(),
        parallel: new.rules.max_workers.clamp(1, 8),
        budget_turns: 0,
        review: false,
    };
    let goal_run = goals::driver::create_for_lead(home, &workers, &id)?;
    let mut rules = new.rules.clone();
    rules.max_workers = rules.max_workers.clamp(1, 8);
    let lead = Lead {
        id: id.clone(),
        title,
        goal: goal.to_string(),
        project: project.to_string_lossy().into_owned(),
        folder: folder.to_string_lossy().into_owned(),
        agent,
        machine: new.machine.clone(),
        source: new.source.clone(),
        state: LeadState::Running,
        pause: None,
        stop_reason: None,
        created_at: now,
        goal_run: Some(goal_run),
        run_branch: None,
        base: None,
        shift: None,
        shifts: 0,
        restart_at: None,
        queue: Vec::new(),
        outbox: Vec::new(),
        approvals: Vec::new(),
        plan: Default::default(),
        workers: Vec::new(),
        day: goals::engine::day_of(now),
        turns_today: 0,
        extra_turns: 0,
        accounts_tried: Vec::new(),
        account: None,
        turns: 0,
        next_wake: None,
        prs: Vec::new(),
        ci_polled: 0,
        seen_items: Vec::new(),
        source_seeded: false,
        source_polled: 0,
        error: None,
        rules,
    };
    store::save_rules(home, &id, &lead.rules)?;
    store::save(home, &lead)?;
    app_session::write_atomic(&store::file(home, &id, "handoff.md"), "# Handoff\n\nNo shift has handed over yet.\n")?;
    store::journal(home, &id, &format!("Lead created in {}: {}", lead.project, goals::engine::one_line(goal, 300)));
    Ok(id)
}

/// A user action (or one of the Lead's tools) on Lead `id`, with what it does at once. The driver does the rest.
pub fn act(cfg: &Config, id: &str, action: Action) -> Res<()> {
    feed(cfg, id, Event::User(action))
}

/// Whether this process is the `bca` command line (the app drives on threads of its own instead).
fn in_cli() -> bool {
    std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s == "bca")).unwrap_or(false)
}

/// Starts a driver for Lead `id` in the background, as its own process (`bca lead drive <id>`).
pub fn kick(id: &str) {
    if in_cli() {
        crate::checkpoint::spawn_bca(&["lead", "drive", id]);
    }
}

/// The workers' Goals run is driven by its own driver: a process from the CLI, the app's goal watcher in the app.
fn kick_workers(run: &str) {
    if in_cli() {
        goals::driver::kick(run);
    }
}

/// How the Lead's world is: its conversation, its workers, handoff.md and STOP.
pub fn observe(home: &Path, lead: &Lead, records: &[Agent]) -> World {
    let now = now_secs();
    let panes = Tmux::from_env().pane_snapshot(records).panes;
    let queued = goals::driver::app_running(home);
    let status_of = |name: &str| records.iter().find(|a| a.name == name).map(|r| (r, r.effective_status(&panes)));
    let conversation = lead.shift.as_ref().filter(|s| s.live()).and_then(|s| s.agent.as_deref()).map(|name| match status_of(name) {
        Some((record, status)) => {
            let waiting = matches!(status, Status::Idle | Status::NeedsReply);
            let inbox = queued && matches!(record.kind, Kind::Claude | Kind::Codex) && status == Status::Running;
            Seen { ready: waiting || inbox, exited: status == Status::Exited, idle_for: if waiting { now.saturating_sub(record.status_since) } else { 0 } }
        }
        None => Seen { ready: false, exited: true, idle_for: 0 },
    });
    let run = lead.goal_run.as_deref().and_then(|r| goals::store::load(home, r).ok());
    let workers = run.as_ref().map(|run| {
        run.subgoals
            .iter()
            .map(|sg| engine::Worker {
                item: sg.item.id.clone(),
                state: sg.state.label().to_string(),
                agent: sg.agent.clone(),
                branch: sg.branch.clone(),
                turns: sg.turns,
                needs_approval: sg.agent.as_deref().and_then(status_of).is_some_and(|(_, s)| s == Status::NeedsApproval),
                failure: sg.failure.clone(),
            })
            .collect()
    });
    World {
        now,
        conversation,
        handoff_mtime: store::mtime(&store::file(home, &lead.id, "handoff.md")),
        stop_file: store::file(home, &lead.id, "STOP").exists(),
        workers,
        worker_turns_today: run.as_ref().filter(|r| r.day == goals::engine::day_of(now)).map_or(0, |r| r.turns_today),
        run_branch: run.as_ref().and_then(|r| r.run_branch.clone().zip(r.base.clone())),
    }
}

/// Whether the engine has work due for `lead` now.
pub fn has_work(lead: &Lead, world: &World) -> bool {
    lead.active() && !engine::next(&mut lead.clone(), world).is_empty()
}

/// Applies `event` and carries out what it does at once.
fn feed(cfg: &Config, id: &str, event: Event) -> Res<()> {
    let effects = store::with_lead(&cfg.home, id, |lead| engine::apply(lead, event, now_secs()))??;
    for effect in effects {
        if let Some(event) = execute(cfg, id, effect) {
            feed(cfg, id, event)?;
        }
    }
    Ok(())
}

/// Keeps the workers' run at the Lead's `max_workers` (the user may change rules.json).
fn sync_workers(home: &Path, lead: &Lead) {
    let Some(run) = lead.goal_run.as_deref() else { return };
    let want = lead.rules.max_workers.clamp(1, 8);
    let _ = goals::store::with_run(home, run, |r| r.parallel = want);
}

/// Drives Lead `id` until nothing is due. Returns at once when another driver has it.
pub fn drive(cfg: &Config, id: &str) -> Res<()> {
    let home = cfg.home.as_path();
    loop {
        let Some(_lock) = store::try_lock_driver(home, id)? else { return Ok(()) };
        sync_workers(home, &store::load(home, id)?);
        let mut progress = Instant::now();
        loop {
            let snapshot = store::load(home, id)?;
            let world = observe(home, &snapshot, &agent::list().0);
            let effects = store::with_lead(home, id, |lead| engine::next(lead, &world))?;
            if effects.is_empty() {
                let lead = store::load(home, id)?;
                let starting = lead.shift.as_ref().is_some_and(|s| s.phase == engine::Phase::Starting);
                if lead.active() && (!lead.outbox.is_empty() || starting) && progress.elapsed() < WAIT {
                    std::thread::sleep(TICK);
                    continue;
                }
                break;
            }
            progress = Instant::now();
            for effect in effects {
                if let Some(event) = execute(cfg, id, effect) {
                    feed(cfg, id, event)?;
                }
            }
        }
        drop(_lock);
        let lead = store::load(home, id)?;
        if !has_work(&lead, &observe(home, &lead, &agent::list().0)) {
            return Ok(());
        }
    }
}

/// A Lead conversation's turn ended (`bca lead turn-ended`, from its hook): reads the context it used from its
/// transcript (Claude) and drives the Lead on.
pub fn turn_ended(cfg: &Config, agent_name: &str, transcript: Option<&Path>) -> Res<()> {
    let Some(id) = store::lead_of_agent(&cfg.home, agent_name) else { return Ok(()) };
    let lead = store::load(&cfg.home, &id)?;
    let context_tokens = if lead.has_goal_command() {
        transcript.map(Path::to_path_buf).or_else(|| goals::driver::claude_transcript(agent_name)).and_then(|p| super::context_tokens(&goals::matcher::read_tail(&p)))
    } else {
        None
    };
    feed(cfg, &id, Event::TurnEnded { agent: agent_name.to_string(), context_tokens })?;
    drive(cfg, &id)
}

/// For the agent hook: when conversation `name` is a Lead, hands its turn end to `bca lead turn-ended` in the
/// background. `raw` is the hook's JSON input (Claude's names the transcript).
pub fn spawn_turn_ended(home: &Path, name: &str, raw: &str) {
    if store::lead_of_agent(home, name).is_none() {
        return;
    }
    let transcript = serde_json::from_str::<serde_json::Value>(raw).ok().and_then(|v| v["transcript_path"].as_str().map(str::to_string)).unwrap_or_default();
    crate::checkpoint::spawn_bca(&["lead", "turn-ended", name, &transcript]);
}

// ---- Effects ------------------------------------------------------------------------------------------------------

fn execute(cfg: &Config, id: &str, effect: Effect) -> Option<Event> {
    let home = cfg.home.as_path();
    let lead = match store::load(home, id) {
        Ok(lead) => lead,
        Err(e) => {
            store::journal(home, id, &e);
            return None;
        }
    };
    let workers = |action: goals::engine::Action| {
        let Some(run) = lead.goal_run.as_deref() else { return };
        match goals::driver::act(cfg, run, action) {
            Ok(()) => kick_workers(run),
            Err(e) => store::journal(home, id, &format!("Workers' run {run}: {e}")),
        }
    };
    match effect {
        Effect::Journal(line) => {
            store::journal(home, id, &line);
            None
        }
        Effect::StartShift => Some(match start_shift(cfg, &lead) {
            Ok(agent) => Event::ShiftStarted { agent },
            Err(error) => Event::ShiftFailed { error },
        }),
        Effect::Deliver { agent, text } => Some(match goals::driver::deliver(home, &agent, &text) {
            Ok(()) => Event::Delivered { agent, text },
            Err(error) => Event::DeliverFailed { agent, text, error },
        }),
        Effect::End { agent } => {
            if let Err(e) = app_session::end_resumable(&agent) {
                store::journal(home, id, &format!("Could not end {agent}: {e}"));
            }
            None
        }
        Effect::PauseWorkers => {
            workers(goals::engine::Action::Pause);
            None
        }
        Effect::ResumeWorkers => {
            workers(goals::engine::Action::Resume);
            None
        }
        Effect::StopWorkers => {
            workers(goals::engine::Action::Stop);
            None
        }
        Effect::SwitchAccount { account } => Some(Event::AccountSwitched { result: switch_account(cfg, &lead, &account), account }),
        Effect::ReadCi { url } => Some(Event::CiRead { state: crate::branch::pr_state(Path::new(&lead.project), &url), url }),
        Effect::ReadSource => Some(Event::SourceRead(read_source(home, &lead))),
    }
}

/// HOOK(accounts): moving a Lead and its workers to another signed-in account when the daily budget is used up.
/// BC Agents has no account switching yet, so this always refuses and the engine waits for the next day (or the
/// user's approval to spend more). When accounts exist, switch the Lead's and the workers' sessions here.
fn switch_account(_cfg: &Config, _lead: &Lead, account: &str) -> Res<()> {
    Err(format!("switching to {account} is not built yet; waiting for the reset"))
}

/// A fresh conversation for the Lead's next shift, in the project folder.
fn start_shift(cfg: &Config, lead: &Lead) -> Res<String> {
    if lead.machine != "local" {
        return Err("Leads on other machines are not supported yet".into());
    }
    let agent = app_session::create_agent_placed(cfg, &lead.agent, &lead.project, None, None, &[], &crate::branch::Place::Here)?;
    store::index_agent(&cfg.home, &agent, &lead.id)?;
    Ok(agent)
}

fn read_source(home: &Path, lead: &Lead) -> Res<Vec<(String, String)>> {
    let name = lead.source.as_ref().map(|s| s.name.clone()).ok_or("The Lead has no task source")?;
    let source = crate::tasksource::find(home, &name)?;
    Ok(crate::tasksource::items(home, &source, Path::new(&lead.project))?.into_iter().map(|i| (i.id, i.title)).collect())
}

// ---- The Lead's tools ---------------------------------------------------------------------------------------------

/// What `bca lead spawn` asks for.
#[derive(Clone, Debug, Default)]
pub struct Spawn {
    pub item: String,
    pub title: Option<String>,
    /// What done looks like (the worker's `/goal` condition).
    pub goal: String,
    pub check: Option<String>,
    pub scope: Vec<String>,
    pub after: Vec<String>,
    pub agent: Option<String>,
}

/// Starts a worker on work item `spawn.item`: a sub-goal of the Lead's Goals run, in its own worktree branched from
/// the run branch, checked by BC Agents and merged into the run branch when its check passes.
pub fn spawn(cfg: &Config, id: &str, spawn: Spawn) -> Res<String> {
    let lead = store::load(&cfg.home, id)?;
    if lead.state != LeadState::Running {
        return Err(format!("The Lead is {}; workers start only while it runs.", lead.state.label()));
    }
    let run = lead.goal_run.clone().ok_or("The Lead has no workers' run")?;
    if let Some(a) = spawn.agent.as_deref().filter(|a| Kind::of_command(a) != Kind::of_command(&lead.agent)) {
        return Err(format!("This Lead's workers run {}; a worker on {a} is not supported yet.", lead.agent));
    }
    if spawn.goal.trim().is_empty() {
        return Err("Say what done looks like with --goal.".into());
    }
    let known = lead.plan.items.iter().find(|i| i.id == spawn.item);
    let title = spawn.title.clone().filter(|t| !t.trim().is_empty()).or_else(|| known.map(|i| i.title.clone())).unwrap_or_else(|| spawn.item.clone());
    let item = goals::plan::PlanItem {
        id: spawn.item.clone(),
        title: title.clone(),
        condition: spawn.goal.trim().to_string(),
        check: spawn.check.clone().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()),
        paths: spawn.scope.clone(),
        depends_on: spawn.after.clone(),
    };
    let warning = item.check.is_none().then_some(" It has no --check, so only the goal evaluator judges it; add one wherever you can.").unwrap_or_default();
    goals::driver::act(cfg, &run, goals::engine::Action::Add { item })?;
    kick_workers(&run);
    act(cfg, id, Action::Item {
        id: spawn.item.clone(),
        title: Some(title),
        milestone: None,
        status: Some(engine::ItemStatus::Working),
        owner: Some("worker".into()),
        branch: None,
        note: None,
    })?;
    store::journal(&cfg.home, id, &format!("Spawned a worker on {}.", spawn.item));
    Ok(format!(
        "Worker {} added to {run}; it starts when a slot is free (at most {} at once) and you are woken when it is done or blocked.{warning}",
        spawn.item, lead.rules.max_workers
    ))
}

fn toplevel(project: &str) -> Res<PathBuf> {
    crate::workspace::value(Path::new(project), &["rev-parse", "--show-toplevel"]).map(PathBuf::from)
}

/// Merges the Lead's run branch into its base, only with the user's approval (which it uses up).
pub fn merge_main(cfg: &Config, id: &str) -> Res<String> {
    let lead = store::load(&cfg.home, id)?;
    let (Some(branch), Some(base)) = (lead.run_branch.clone(), lead.base.clone()) else {
        return Err("The Lead has no run branch yet (it is made when the first worker starts).".into());
    };
    let approval = lead.merge_approval(&base)?;
    let top = toplevel(&lead.project)?;
    let checks = crate::branch::configured_checks(&top);
    let report = crate::workspace::merge_report(&top, &base, &checks, std::slice::from_ref(&branch))?;
    if let Some(c) = report.conflicts.first() {
        return Err(format!("{branch} conflicts with {base} in {}; nothing was merged.", c.files.join(", ")));
    }
    if let Some(c) = report.check_failed.first() {
        return Err(format!("A check failed; nothing was merged:\n{}", c.detail));
    }
    if let Some(e) = report.main_error {
        return Err(e);
    }
    act(cfg, id, Action::UseApproval { id: approval.clone() })?;
    let said = if report.merged.is_empty() { format!("{branch} was already in {base}") } else { format!("Merged {branch} into {base}") };
    store::journal(&cfg.home, id, &format!("{said} (approval {approval})."));
    Ok(said)
}

/// Closes a task source item, only with the user's approval `approval`.
pub fn close_task(cfg: &Config, id: &str, approval: &str) -> Res<String> {
    let lead = store::load(&cfg.home, id)?;
    let (source_name, item) = lead.close_approval(approval)?;
    let source = crate::tasksource::find(&cfg.home, &source_name)?;
    let done = crate::tasksource::moved(&cfg.home, &source, &item, crate::tasksource::Moment::Merged, "Closed by the Lead with the user's approval.", Path::new(&lead.project))?;
    act(cfg, id, Action::UseApproval { id: approval.to_string() })?;
    let said = format!("{source_name} {item}: {}", if done.is_empty() { "nothing to change in its settings".to_string() } else { done.join(", ") });
    store::journal(&cfg.home, id, &said);
    Ok(said)
}

/// Pushes the run branch and opens (or finds) its pull request into the base; the Lead may do this itself.
pub fn open_pr(cfg: &Config, id: &str, title: Option<&str>) -> Res<String> {
    let lead = store::load(&cfg.home, id)?;
    let (Some(branch), Some(base)) = (lead.run_branch.as_deref(), lead.base.as_deref()) else {
        return Err("The Lead has no run branch yet.".into());
    };
    let mut body = format!("{}\n\nWork items:\n", lead.goal.trim());
    for i in &lead.plan.items {
        body.push_str(&format!("- [{}] {}: {}\n", if i.status == engine::ItemStatus::Done { "x" } else { " " }, i.id, i.title));
    }
    let url = crate::branch::open_pr_for(&toplevel(&lead.project)?, branch, base, title.unwrap_or(&lead.title), &body)?;
    act(cfg, id, Action::WatchPr { url: url.clone() })?;
    store::journal(&cfg.home, id, &format!("Pull request: {url}"));
    Ok(url)
}

/// For `bca git merge`: when the merge concerns a Lead (the caller is a Lead's conversation, or the worktree is one of
/// its workers') and goes into the Lead's base or `main`/`master`, the Lead's approval to merge there; `Ok(None)` when
/// no Lead is concerned; an error when the approval is missing.
pub fn merge_gate(home: &Path, caller: Option<&str>, root: &Path, base: &str) -> Res<Option<(String, String)>> {
    let same = |a: &Path, b: &str| a.canonicalize().ok() == Path::new(b).canonicalize().ok();
    let id = caller.and_then(|c| store::lead_of_agent(home, c)).or_else(|| {
        goals::store::list(home).into_iter().filter(|r| r.lead.is_some()).find(|r| r.subgoals.iter().any(|s| s.worktree.as_deref().is_some_and(|w| same(root, w)))).and_then(|r| r.lead)
    });
    let Some(id) = id else { return Ok(None) };
    let lead = store::load(home, &id)?;
    if lead.base.as_deref() != Some(base) && !matches!(base, "main" | "master") {
        return Ok(None);
    }
    Ok(Some((id, lead.merge_approval(base)?)))
}

/// Marks a merge approval used after `bca git merge` merged with it.
pub fn used(cfg: &Config, lead: &str, approval: &str) -> Res<()> {
    act(cfg, lead, Action::UseApproval { id: approval.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-lead-driver-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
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
        std::fs::write(proj.join("a.txt"), "a\n").unwrap();
        sh(&proj, &["add", "."]);
        sh(&proj, &["commit", "-qm", "start"]);
        proj
    }

    fn cfg(home: &Path) -> Config {
        let mut cfg = app_session::cli_config();
        cfg.home = home.to_path_buf();
        cfg
    }

    #[test]
    fn a_lead_has_its_folder_rules_and_workers_run_and_merging_into_main_waits_for_approval() {
        let root = temp("create");
        let (home, proj) = (root.join("home"), repo(&root));
        let cfg = cfg(&home);
        let new = NewLead { goal: "Ship the importer\nwith tests".into(), project: proj.clone(), agent: String::new(), machine: "local".into(), source: None, rules: Rules { max_workers: 3, daily_turns: 40, ..Default::default() } };
        assert!(create(&home, &NewLead { machine: "mac-2".into(), ..new.clone() }).unwrap_err().contains("coming"));
        assert!(create(&home, &NewLead { agent: "kimi".into(), ..new.clone() }).is_err());
        let id = create(&home, &new).unwrap();
        let lead = store::load(&home, &id).unwrap();
        assert_eq!((lead.title.as_str(), lead.agent.as_str(), lead.rules.daily_turns), ("Ship the importer", "claude", 40));
        for name in ["state.json", "rules.json", "plan.md", "journal.md", "handoff.md"] {
            assert!(store::file(&home, &id, name).is_file(), "{name}");
        }
        let run = goals::store::load(&home, lead.goal_run.as_deref().unwrap()).unwrap();
        assert_eq!((run.lead.as_deref(), run.parallel, run.state), (Some(id.as_str()), 3, goals::engine::RunState::Running));
        assert_eq!(store::resolve(&home, "importer").unwrap(), id);

        // The plan is kept in state.json and written out as plan.md.
        act(&cfg, &id, Action::Milestone { id: "m1".into(), title: "Importer".into() }).unwrap();
        act(&cfg, &id, Action::Item { id: "parse".into(), title: Some("Parse CSV".into()), milestone: Some("m1".into()), status: None, owner: None, branch: None, note: None }).unwrap();
        assert!(store::read(&home, &id, "plan.md").contains("## m1 — Importer (0/1 done)\n\n- [ ] parse — Parse CSV (status: todo)"));

        // Merging into main: refused without approval, done with it, and the approval counts once.
        let branch = "bca/lead/ship-the-importer";
        sh(&proj, &["branch", branch]);
        store::with_lead(&home, &id, |l| {
            l.run_branch = Some(branch.into());
            l.base = Some("main".into());
        })
        .unwrap();
        let err = merge_main(&cfg, &id).unwrap_err();
        assert!(err.contains("bca lead request merge"), "{err}");
        let wt = proj.parent().unwrap().join("lead-wt");
        sh(&proj, &["worktree", "add", "-q", wt.to_str().unwrap(), branch]);
        std::fs::write(wt.join("b.txt"), "b\n").unwrap();
        sh(&wt, &["add", "."]);
        sh(&wt, &["commit", "-qm", "b"]);
        let gate = merge_gate(&home, None, &wt, "main").unwrap();
        assert_eq!(gate, None, "a worktree that is not a worker's, and no Lead caller");
        let ask = engine::Ask::MergeMain { branch: branch.into(), into: "main".into() };
        act(&cfg, &id, Action::Request { ask, why: "m1 is done".into() }).unwrap();
        assert!(merge_main(&cfg, &id).unwrap_err().contains("waits for the user's approval of request a1"));
        act(&cfg, &id, Action::Approve { id: "a1".into() }).unwrap();
        assert_eq!(merge_main(&cfg, &id).unwrap(), format!("Merged {branch} into main"));
        assert_eq!(sh(&proj, &["show", "main:b.txt"]), "b");
        assert!(merge_main(&cfg, &id).is_err(), "used once");
        let lead = store::load(&home, &id).unwrap();
        assert_eq!(lead.approvals[0].decision, engine::Decision::Used);
        assert!(lead.queue.iter().any(|q| matches!(&q.wake, engine::Wake::Approval { approved: true, .. })), "the Lead hears the answer");
        // A Lead conversation calling bca git merge into main is gated too.
        store::index_agent(&home, "claude-lead", &id).unwrap();
        assert!(merge_gate(&home, Some("claude-lead"), &wt, "main").unwrap_err().contains("needs the user's approval"));
        assert_eq!(merge_gate(&home, Some("claude-lead"), &wt, "feature-x").unwrap(), None, "not the main branch");
        let _ = std::fs::remove_dir_all(&root);
    }
}
