//! A goal run as a pure state machine: [`apply`] takes what happened (a turn ended, a check finished, the user
//! acted) and changes the run; [`next`] looks at the run and the conversations as they are and claims the work that
//! is due (start a sub-goal, deliver a message, run a check, merge). Neither touches files, Git or tmux: the driver
//! (`driver.rs`) carries the effects out and reports back with events. The run is saved as `state.json`.

use super::matcher::Verdict;
use super::plan::{Plan, PlanItem};
use crate::agent::Kind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// Fresh sessions a sub-goal gets before it is blocked: the first try and one retry.
pub const ATTEMPTS: u32 = 2;
/// "continue" messages after a failed check, for agents without `/goal`.
pub const NUDGES: u32 = 3;
/// A Claude session idle this long with its goal unresolved has stopped its loop.
pub const STALL_SECS: u64 = 600;
/// A claimed job (start, check, merge, delivery) not reported back in this long is taken up again.
pub const JOB_SECS: u64 = 15 * 60;
/// The evaluator is told to give up after this many turns.
pub const MAX_TURNS: u32 = 30;
/// `/goal <condition>`'s limit.
pub const GOAL_LIMIT: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// The planning conversation is writing plan.json.
    Planning,
    /// The plan waits for the user's Run.
    Review,
    Running,
    Paused,
    Stopped,
    /// Every sub-goal is done or skipped and the final check ran: ready for a pull request.
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    User,
    /// The daily turn budget is used up; the run goes on the next day.
    Budget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubState {
    Waiting,
    Starting,
    Working,
    Checking,
    Merging,
    Done,
    /// Failed twice (or cannot run): waits for the user.
    Blocked,
    Skipped,
}

impl SubState {
    fn active(self) -> bool {
        matches!(self, SubState::Starting | SubState::Working | SubState::Checking | SubState::Merging)
    }

    fn settled(self) -> bool {
        matches!(self, SubState::Done | SubState::Skipped)
    }

    pub fn label(self) -> &'static str {
        match self {
            SubState::Waiting => "waiting",
            SubState::Starting => "starting",
            SubState::Working => "working",
            SubState::Checking => "checking",
            SubState::Merging => "merging",
            SubState::Done => "done",
            SubState::Blocked => "blocked",
            SubState::Skipped => "skipped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub ok: bool,
    /// The last lines of its output.
    pub tail: String,
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubGoal {
    #[serde(flatten)]
    pub item: PlanItem,
    pub state: SubState,
    /// The session working on it now (or last).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Every session it had, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Fresh sessions started in the current round (Retry starts a new round).
    #[serde(default)]
    pub attempt: u32,
    /// The `/goal` was issued again after a failed check (once per session).
    #[serde(default)]
    pub reissued: bool,
    #[serde(default)]
    pub nudges: u32,
    #[serde(default)]
    pub turns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_result: Option<CheckResult>,
    /// Why the last session failed, told to the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// The condition exactly as sent with `/goal` (with BC Agents' context), which the transcript repeats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<String>,
    /// When the claimed start, check or merge began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<u64>,
    /// Shown beside it: paused by a usage limit, and the like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl SubGoal {
    pub fn new(item: PlanItem) -> Self {
        SubGoal {
            item,
            state: SubState::Waiting,
            agent: None,
            sessions: Vec::new(),
            branch: None,
            worktree: None,
            attempt: 0,
            reissued: false,
            nudges: 0,
            turns: 0,
            check_result: None,
            failure: None,
            sent: None,
            job: None,
            note: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outgoing {
    pub agent: String,
    pub text: String,
    /// When its delivery was claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sending: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    /// A short name for lists and branch names.
    pub title: String,
    pub goal: String,
    pub project: String,
    /// The run folder: plan.json, journal.md, state.json.
    pub folder: String,
    /// The agent command: `claude` (default), `codex` or another.
    pub agent: String,
    pub parallel: u32,
    /// Sub-goal turns a day; 0 is no limit.
    #[serde(default)]
    pub budget_turns: u32,
    pub review: bool,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<PauseReason>,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner_job: Option<u64>,
    /// plan.json's modification time when it was last read.
    #[serde(default)]
    pub plan_seen: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_error: Option<String>,
    /// The goal-level check, run on the run branch at the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_check: Option<CheckResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_job: Option<u64>,
    /// `bca/goal/<slug>`, made from the project's HEAD at Run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_branch: Option<String>,
    /// What the run branch was made from, and where its pull request goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_job: Option<u64>,
    pub subgoals: Vec<SubGoal>,
    #[serde(default)]
    pub outbox: Vec<Outgoing>,
    /// Days since the epoch (UTC) that `turns_today` counts.
    #[serde(default)]
    pub day: u64,
    #[serde(default)]
    pub turns_today: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
    /// The last thing that went wrong in the driver, shown on the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Exited conversations with messages waiting were asked to resume at this time.
    #[serde(default)]
    pub resumed: HashMap<String, u64>,
    /// The Lead (`crate::lead`) whose workers this run holds. Such a run has no planner: the Lead adds sub-goals
    /// ([`Action::Add`]) over days, and the run never finishes by itself; its blocked sub-goals go to the Lead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    /// The project folder is not in Git (or has no commit): no run branch, worktrees, merges or pull request; each
    /// sub-goal works in the folder itself, one at a time, and is done when its goal (and check) is met.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain: bool,
}

/// What the user can do to a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// Start working through the reviewed plan.
    Run,
    Pause,
    Resume,
    Stop,
    /// (Re)start planning with a fresh planner.
    Replan,
    Retry { id: String },
    Skip { id: String },
    /// Change a sub-goal that has not started (or is blocked).
    Edit { id: String, title: String, condition: String, check: Option<String> },
    Drop { id: String },
    /// Move a not-started sub-goal one place up (`-1`) or down (`1`).
    Move { id: String, by: i32 },
    /// Fold `other` into `id` (both not started).
    Merge { id: String, other: String },
    /// Ask the planning conversation to split a blocked sub-goal.
    Split { id: String },
    /// Add a sub-goal to the plan of a run under way (a Lead's worker).
    Add { item: PlanItem },
}

/// What happened, reported to [`apply`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    User(Action),
    PlannerStarted(String),
    PlannerFailed(String),
    /// plan.json was read (its modification time and what it held).
    PlanRead(Result<Plan, String>),
    RunBranch(Result<(String, String), String>),
    Started { id: String, agent: String, branch: Option<String>, worktree: Option<String> },
    StartFailed { id: String, error: String },
    Delivered { agent: String, text: String },
    DeliverFailed { agent: String, text: String, error: String },
    TurnEnded { agent: String, verdict: Option<Verdict> },
    Checked { id: String, ok: bool, tail: String },
    Merged { id: String, result: Result<String, String> },
    FinalChecked { ok: bool, tail: String },
    PrOpened(Result<String, String>),
}

/// Work for the driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    StartPlanner,
    ReadPlan,
    CreateRunBranch,
    Start { id: String },
    Deliver { agent: String, text: String },
    /// Start an exited conversation again (messages wait for it).
    Resume { agent: String },
    Check { id: String, command: String },
    Merge { id: String },
    FinalCheck { command: String },
    /// End a conversation, keeping it resumable.
    End { agent: String },
    /// A line for journal.md.
    Journal(String),
}

/// A conversation as the scheduler sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// It can take a message now.
    pub ready: bool,
    pub exited: bool,
    /// Seconds it has been waiting for input (0 while it works).
    pub idle_for: u64,
}

#[derive(Clone, Debug, Default)]
pub struct World {
    pub now: u64,
    pub agents: HashMap<String, Seen>,
    /// plan.json's modification time, when it exists.
    pub plan_mtime: Option<u64>,
}

pub fn day_of(now: u64) -> u64 {
    now / 86_400
}

impl Run {
    pub fn kind(&self) -> Kind {
        Kind::of_command(&self.agent)
    }

    /// Whether this agent has Claude Code's `/goal`.
    pub fn has_goal_command(&self) -> bool {
        self.kind() == Kind::Claude
    }

    fn find(&self, id: &str) -> Option<usize> {
        self.subgoals.iter().position(|s| s.item.id == id)
    }

    /// Why a sub-goal cannot run with this run's agent, if it cannot.
    pub fn cannot_run(&self, sg: &SubGoal) -> Option<String> {
        (!self.has_goal_command() && sg.item.check.is_none())
            .then(|| format!("{} has no /goal, so this sub-goal needs a check command to know when it is done.", self.agent))
    }

    pub fn active(&self) -> bool {
        matches!(self.state, RunState::Planning | RunState::Review | RunState::Running | RunState::Paused)
    }

    fn deps_done(&self, sg: &SubGoal) -> bool {
        sg.item.depends_on.iter().all(|d| self.subgoals.iter().any(|o| &o.item.id == d && o.state.settled()))
    }

    fn say(&mut self, agent: &str, text: String) {
        self.outbox.push(Outgoing { agent: agent.to_string(), text, sending: None });
    }

    /// The prompt for a sub-goal's session: `/goal <condition and context>` for Claude, a plain prompt otherwise.
    pub fn goal_text(&self, sg: &SubGoal) -> String {
        let mut condition = sg.item.condition.trim().to_string();
        // Only the condition decides: the larger goal is background, other sub-goals cover the rest of it, and a judge
        // that read it as part of the condition would never let this one finish.
        let mut context = format!(
            " (Only the condition before this bracket decides when this is done. Background, NOT part of the condition: this is sub-goal \"{}\" of a larger goal that other sessions handle the rest of: {}. Work in this folder only and commit your changes.",
            sg.item.title.trim(),
            one_line(&self.goal, 300)
        );
        if let Some(check) = &sg.item.check {
            context.push_str(&format!(" It is checked with: {check}."));
        }
        if let Some(why) = &sg.failure {
            context.push_str(&format!(" An earlier attempt failed: {}.", one_line(why, 600)));
        }
        if self.has_goal_command() {
            context.push_str(&format!(" If this is still not met after {MAX_TURNS} turns, it is impossible.)"));
            let room = GOAL_LIMIT - "/goal ".len() - condition.chars().count();
            condition.push_str(&context.chars().take(room).collect::<String>());
            format!("/goal {condition}")
        } else {
            context.push(')');
            format!("{condition}{context}")
        }
    }

    fn clear_goals(&mut self) {
        if !self.has_goal_command() {
            return;
        }
        let agents: Vec<String> = self.subgoals.iter().filter(|s| s.state == SubState::Working).filter_map(|s| s.agent.clone()).collect();
        for agent in agents {
            self.say(&agent, "/goal clear".into());
        }
    }

    fn pause(&mut self, reason: PauseReason, effects: &mut Vec<Effect>) {
        if self.state != RunState::Running {
            return;
        }
        self.state = RunState::Paused;
        self.pause = Some(reason);
        self.clear_goals();
        effects.push(Effect::Journal(match reason {
            PauseReason::User => "Paused.".into(),
            PauseReason::Budget => format!("Paused: the daily budget of {} turns is used up; it goes on tomorrow.", self.budget_turns),
        }));
    }

    fn resume(&mut self, effects: &mut Vec<Effect>) {
        if self.state != RunState::Paused {
            return;
        }
        self.state = RunState::Running;
        self.pause = None;
        let working: Vec<usize> = (0..self.subgoals.len()).filter(|&i| self.subgoals[i].state == SubState::Working).collect();
        for i in working {
            let sg = &self.subgoals[i];
            let Some(agent) = sg.agent.clone() else { continue };
            let text = if self.has_goal_command() { sg.sent.as_ref().map(|c| format!("/goal {c}")).unwrap_or_else(|| self.goal_text(sg)) } else { "continue".into() };
            self.say(&agent, text);
        }
        effects.push(Effect::Journal("Resumed.".into()));
    }

    /// A session failed: a fresh one tries once more, then the sub-goal waits for the user.
    fn fail(&mut self, i: usize, reason: String, effects: &mut Vec<Effect>) {
        let sg = &mut self.subgoals[i];
        if let Some(agent) = sg.agent.take() {
            self.outbox.retain(|o| o.agent != agent);
            effects.push(Effect::End { agent });
        }
        let sg = &mut self.subgoals[i];
        sg.failure = Some(reason.clone());
        sg.job = None;
        sg.reissued = false;
        sg.nudges = 0;
        if sg.attempt < ATTEMPTS {
            sg.state = SubState::Waiting;
            effects.push(Effect::Journal(format!("{} failed ({}); retrying in a fresh session.", sg.item.id, one_line(&reason, 300))));
        } else {
            sg.state = SubState::Blocked;
            effects.push(Effect::Journal(format!("{} is blocked: {}", sg.item.id, one_line(&reason, 300))));
        }
    }

    /// A newer plan while the run is under way: started and finished sub-goals stay as they are, not-started ones
    /// take the plan's version, new ones are added and not-started ones the plan left out go.
    fn take_plan(&mut self, plan: Plan) -> Result<(), String> {
        let mut next = Vec::new();
        for item in plan.subgoals {
            match self.find(&item.id).map(|i| self.subgoals[i].clone()) {
                Some(old) if !matches!(old.state, SubState::Waiting | SubState::Blocked) => next.push(old),
                Some(old) => next.push(SubGoal { item, state: SubState::Waiting, attempt: 0, ..old }),
                None => next.push(SubGoal::new(item)),
            }
        }
        for old in &self.subgoals {
            if !next.iter().any(|s| s.item.id == old.item.id) && !matches!(old.state, SubState::Waiting | SubState::Blocked) {
                next.push(old.clone());
            }
        }
        let items: Vec<PlanItem> = next.iter().map(|s| s.item.clone()).collect();
        super::plan::validate(&items)?;
        self.subgoals = next;
        if plan.check.is_some() {
            self.check = plan.check;
        }
        Ok(())
    }

    fn editable(&self, id: &str) -> Result<usize, String> {
        let i = self.find(id).ok_or_else(|| format!("No sub-goal {id}"))?;
        if !matches!(self.subgoals[i].state, SubState::Waiting | SubState::Blocked) {
            return Err(format!("{id} has started; only sub-goals that have not started (or are blocked) can be changed."));
        }
        Ok(i)
    }

    fn act(&mut self, action: Action, effects: &mut Vec<Effect>) -> Result<(), String> {
        match action {
            Action::Run => {
                if self.state != RunState::Review {
                    return Err("Only a reviewed plan can be run.".into());
                }
                self.state = RunState::Running;
                effects.push(Effect::Journal("Run.".into()));
            }
            Action::Pause => self.pause(PauseReason::User, effects),
            Action::Resume => self.resume(effects),
            Action::Stop => {
                if !self.active() {
                    return Ok(());
                }
                self.clear_goals();
                self.outbox.clear();
                self.state = RunState::Stopped;
                for sg in self.subgoals.iter_mut().filter(|s| s.state.active()) {
                    if let Some(agent) = &sg.agent {
                        effects.push(Effect::End { agent: agent.clone() });
                    }
                    sg.job = None;
                }
                if let Some(planner) = &self.planner {
                    effects.push(Effect::End { agent: planner.clone() });
                }
                effects.push(Effect::Journal("Stopped.".into()));
            }
            Action::Replan => {
                if self.subgoals.iter().any(|s| s.state != SubState::Waiting) {
                    return Err("Sub-goals have started; ask the planner to split one instead.".into());
                }
                if let Some(planner) = self.planner.take() {
                    self.outbox.retain(|o| o.agent != planner);
                    effects.push(Effect::End { agent: planner });
                }
                self.state = RunState::Planning;
                self.planner_job = None;
                self.plan_error = None;
                effects.push(Effect::Journal("Planning again.".into()));
            }
            Action::Retry { id } => {
                let i = self.find(&id).ok_or_else(|| format!("No sub-goal {id}"))?;
                if !matches!(self.subgoals[i].state, SubState::Blocked | SubState::Skipped | SubState::Waiting) {
                    return Err(format!("{id} is {}; only a blocked or skipped sub-goal can be retried.", self.subgoals[i].state.label()));
                }
                let sg = &mut self.subgoals[i];
                sg.state = SubState::Waiting;
                sg.attempt = 0;
                effects.push(Effect::Journal(format!("{id}: retry.")));
            }
            Action::Skip { id } => {
                let i = self.find(&id).ok_or_else(|| format!("No sub-goal {id}"))?;
                if self.subgoals[i].state == SubState::Done {
                    return Err(format!("{id} is done."));
                }
                if let Some(agent) = self.subgoals[i].agent.clone().filter(|_| self.subgoals[i].state.active()) {
                    self.outbox.retain(|o| o.agent != agent);
                    effects.push(Effect::End { agent });
                }
                let sg = &mut self.subgoals[i];
                sg.state = SubState::Skipped;
                sg.job = None;
                effects.push(Effect::Journal(format!("{id}: skipped.")));
            }
            Action::Edit { id, title, condition, check } => {
                let i = self.editable(&id)?;
                let mut items: Vec<PlanItem> = self.subgoals.iter().map(|s| s.item.clone()).collect();
                items[i].title = title.trim().to_string();
                items[i].condition = condition.trim().to_string();
                items[i].check = check.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
                super::plan::validate(&items)?;
                self.subgoals[i].item = items.swap_remove(i);
                effects.push(Effect::Journal(format!("{id}: edited.")));
            }
            Action::Drop { id } => {
                let i = self.editable(&id)?;
                self.subgoals.remove(i);
                for sg in &mut self.subgoals {
                    sg.item.depends_on.retain(|d| d != &id);
                }
                effects.push(Effect::Journal(format!("{id}: dropped from the plan.")));
            }
            Action::Move { id, by } => {
                let i = self.editable(&id)?;
                let j = i as i64 + by.signum() as i64;
                if j >= 0 && (j as usize) < self.subgoals.len() {
                    self.subgoals.swap(i, j as usize);
                }
            }
            Action::Merge { id, other } => {
                if id == other {
                    return Err("Pick two different sub-goals to merge.".into());
                }
                let (i, j) = (self.editable(&id)?, self.editable(&other)?);
                let b = self.subgoals[j].item.clone();
                let a = &mut self.subgoals[i].item;
                a.title = format!("{} + {}", a.title, b.title);
                a.condition = format!("{}\n{}", a.condition, b.condition);
                a.check = match (a.check.take(), b.check) {
                    (Some(x), Some(y)) => Some(format!("({x}) && ({y})")),
                    (x, y) => x.or(y),
                };
                for p in b.paths {
                    if !a.paths.contains(&p) {
                        a.paths.push(p);
                    }
                }
                let deps: BTreeSet<String> = a.depends_on.iter().chain(&b.depends_on).filter(|d| **d != id && **d != other).cloned().collect();
                a.depends_on = deps.into_iter().collect();
                self.subgoals.remove(j);
                for sg in &mut self.subgoals {
                    for d in &mut sg.item.depends_on {
                        if *d == other {
                            *d = id.clone();
                        }
                    }
                    let mut unique = BTreeSet::new();
                    sg.item.depends_on.retain(|d| unique.insert(d.clone()) && *d != sg.item.id);
                }
                let items: Vec<PlanItem> = self.subgoals.iter().map(|s| s.item.clone()).collect();
                super::plan::validate(&items)?;
                effects.push(Effect::Journal(format!("{other} merged into {id}.")));
            }
            Action::Split { id } => {
                let i = self.find(&id).ok_or_else(|| format!("No sub-goal {id}"))?;
                let planner = self.planner.clone().ok_or("The planning conversation is gone; use Replan instead.")?;
                let sg = &self.subgoals[i];
                let why = sg.failure.clone().unwrap_or_else(|| "it is too large".into());
                let text = format!(
                    "Sub-goal {id} (\"{}\") could not be done: {}. Split it into smaller sub-goals: write plan.json again with the same ids for the other sub-goals, new ids for the parts of {id} (drop {id} itself), and depends_on updated.",
                    sg.item.title,
                    one_line(&why, 600)
                );
                self.say(&planner, text);
                effects.push(Effect::Journal(format!("Asked the planner to split {id}.")));
            }
            Action::Add { item } => {
                if !self.active() {
                    return Err("The run has ended; sub-goals can only be added to a run under way.".into());
                }
                let mut items: Vec<PlanItem> = self.subgoals.iter().map(|s| s.item.clone()).collect();
                items.push(item.clone());
                super::plan::validate(&items)?;
                effects.push(Effect::Journal(format!("{} added: {}", item.id, one_line(&item.title, 120))));
                self.subgoals.push(SubGoal::new(item));
            }
        }
        Ok(())
    }
}

/// Applies `event` to `run`; returns what must happen at once (ending sessions, journal lines). An action that
/// cannot be done is an `Err` and changes nothing.
pub fn apply(run: &mut Run, event: Event, now: u64) -> Result<Vec<Effect>, String> {
    let mut effects = Vec::new();
    match event {
        Event::User(action) => {
            let mut changed = run.clone();
            changed.act(action, &mut effects)?;
            *run = changed;
        }
        Event::PlannerStarted(agent) => {
            run.planner = Some(agent.clone());
            run.error = None;
            let text = super::planner_brief(run);
            run.say(&agent, text);
            effects.push(Effect::Journal(format!("Planning in {agent}.")));
        }
        Event::PlannerFailed(error) => {
            run.error = Some(format!("The planning conversation did not start: {error}"));
            effects.push(Effect::Journal(run.error.clone().unwrap_or_default()));
        }
        Event::PlanRead(Err(error)) => {
            run.plan_error = Some(error.clone());
            if let Some(planner) = run.planner.clone() {
                run.say(&planner, format!("plan.json is not usable: {error} Fix it and write plan.json again."));
            }
            effects.push(Effect::Journal(format!("plan.json rejected: {error}")));
        }
        Event::PlanRead(Ok(plan)) => {
            if run.state == RunState::Planning {
                run.subgoals = plan.subgoals.into_iter().map(SubGoal::new).collect();
                run.check = plan.check;
                run.plan_error = None;
                run.state = if run.review { RunState::Review } else { RunState::Running };
                effects.push(Effect::Journal(format!("Plan with {} sub-goals.", run.subgoals.len())));
            } else if run.active() {
                match run.take_plan(plan) {
                    Ok(()) => {
                        run.plan_error = None;
                        effects.push(Effect::Journal("The plan was updated.".into()));
                    }
                    Err(error) => return apply(run, Event::PlanRead(Err(error)), now),
                }
            }
        }
        Event::RunBranch(result) => {
            run.branch_job = None;
            match result {
                Ok((branch, base)) => {
                    effects.push(Effect::Journal(format!("Run branch {branch} made from {base}.")));
                    run.run_branch = Some(branch);
                    run.base = Some(base);
                    run.error = None;
                }
                Err(e) => {
                    run.error = Some(e.clone());
                    run.state = RunState::Review;
                    effects.push(Effect::Journal(format!("Could not make the run branch: {e}")));
                }
            }
        }
        Event::Started { id, agent, branch, worktree } => {
            let Some(i) = run.find(&id) else {
                effects.push(Effect::End { agent });
                return Ok(effects);
            };
            if run.subgoals[i].state != SubState::Starting || !run.active() {
                effects.push(Effect::End { agent });
                return Ok(effects);
            }
            let text = run.goal_text(&run.subgoals[i]);
            let sg = &mut run.subgoals[i];
            sg.state = SubState::Working;
            sg.agent = Some(agent.clone());
            sg.sessions.push(agent.clone());
            sg.branch = branch;
            sg.worktree = worktree;
            sg.job = None;
            sg.reissued = false;
            sg.nudges = 0;
            sg.check_result = None;
            sg.note = None;
            sg.sent = text.strip_prefix("/goal ").map(str::to_string);
            effects.push(Effect::Journal(format!("{id} started in {agent}.")));
            run.say(&agent, text);
        }
        Event::StartFailed { id, error } => {
            if let Some(i) = run.find(&id) {
                run.fail(i, format!("Could not start: {error}"), &mut effects);
            }
        }
        Event::Delivered { agent, text } => {
            if let Some(i) = run.outbox.iter().position(|o| o.agent == agent && o.text == text) {
                run.outbox.remove(i);
            }
        }
        Event::DeliverFailed { agent, text, error } => {
            if let Some(o) = run.outbox.iter_mut().find(|o| o.agent == agent && o.text == text) {
                o.sending = None;
            }
            run.error = Some(format!("Could not send to {agent}: {error}"));
        }
        Event::TurnEnded { agent, verdict } => {
            let Some(i) = run.subgoals.iter().position(|s| s.agent.as_deref() == Some(agent.as_str()) && s.state == SubState::Working) else {
                return Ok(effects);
            };
            if run.day != day_of(now) {
                run.day = day_of(now);
                run.turns_today = 0;
            }
            run.turns_today += 1;
            run.subgoals[i].turns += 1;
            if run.state == RunState::Running {
                let id = run.subgoals[i].item.id.clone();
                if run.has_goal_command() {
                    match verdict {
                        Some(Verdict::Achieved(reason)) => {
                            effects.push(Effect::Journal(format!("{id}: the goal evaluator says met ({}).", one_line(&reason, 200))));
                            let sg = &mut run.subgoals[i];
                            sg.note = None;
                            sg.state = SubState::Checking;
                            sg.job = None;
                        }
                        Some(Verdict::Failed(reason)) => run.fail(i, reason, &mut effects),
                        Some(Verdict::Paused(reason)) => run.subgoals[i].note = Some(reason),
                        None => {}
                    }
                } else if run.subgoals[i].item.check.is_some() {
                    run.subgoals[i].state = SubState::Checking;
                    run.subgoals[i].job = None;
                }
            }
            if run.budget_turns > 0 && run.turns_today >= run.budget_turns {
                run.pause(PauseReason::Budget, &mut effects);
            }
        }
        Event::Checked { id, ok, tail } => {
            let Some(i) = run.find(&id) else { return Ok(effects) };
            if run.subgoals[i].state != SubState::Checking {
                return Ok(effects);
            }
            run.subgoals[i].check_result = Some(CheckResult { ok, tail: tail.clone(), at: now });
            run.subgoals[i].job = None;
            let agent = run.subgoals[i].agent.clone();
            if ok {
                run.subgoals[i].state = SubState::Merging;
                effects.push(Effect::Journal(format!("{id}: check passed.")));
            } else if run.has_goal_command() && !run.subgoals[i].reissued && agent.is_some() {
                let agent = agent.unwrap_or_default();
                let sent = run.subgoals[i].sent.clone().unwrap_or_else(|| run.subgoals[i].item.condition.clone());
                let sg = &mut run.subgoals[i];
                sg.reissued = true;
                sg.state = SubState::Working;
                let check = sg.item.check.clone().unwrap_or_default();
                run.say(&agent, format!("The check `{check}` failed. Its output ended with:\n{tail}\nFix this before you consider the goal met."));
                run.say(&agent, format!("/goal {sent}"));
                effects.push(Effect::Journal(format!("{id}: check failed; the goal was issued again.")));
            } else if !run.has_goal_command() && run.subgoals[i].nudges < NUDGES && agent.is_some() {
                let sg = &mut run.subgoals[i];
                sg.nudges += 1;
                sg.state = SubState::Working;
                run.say(&agent.unwrap_or_default(), format!("continue: the check still fails:\n{tail}"));
                effects.push(Effect::Journal(format!("{id}: check failed; told the agent to continue.")));
            } else {
                run.fail(i, format!("The check failed:\n{tail}"), &mut effects);
            }
        }
        Event::Merged { id, result } => {
            let Some(i) = run.find(&id) else { return Ok(effects) };
            if run.subgoals[i].state != SubState::Merging {
                return Ok(effects);
            }
            match result {
                Ok(what) => {
                    let sg = &mut run.subgoals[i];
                    sg.state = SubState::Done;
                    sg.job = None;
                    sg.failure = None;
                    effects.push(Effect::Journal(format!("{id} done: {what}")));
                    if let Some(agent) = sg.agent.clone() {
                        run.outbox.retain(|o| o.agent != agent);
                        effects.push(Effect::End { agent });
                    }
                }
                Err(e) => run.fail(i, format!("Merging into the run branch failed: {e}"), &mut effects),
            }
        }
        Event::FinalChecked { ok, tail } => {
            run.final_job = None;
            run.final_check = Some(CheckResult { ok, tail, at: now });
            run.state = RunState::Finished;
            effects.push(Effect::Journal(if ok { "Final check passed; ready for a pull request.".into() } else { "Final check failed; see its output before opening a pull request.".into() }));
        }
        Event::PrOpened(Ok(url)) => {
            effects.push(Effect::Journal(format!("Pull request: {url}")));
            run.pr = Some(url);
            run.error = None;
        }
        Event::PrOpened(Err(e)) => run.error = Some(e),
    }
    Ok(effects)
}

/// Claims the work that is due now and returns it; the claims are recorded in `run`, so calling it again before
/// the work is reported back gives nothing new.
pub fn next(run: &mut Run, world: &World) -> Vec<Effect> {
    let now = world.now;
    let mut effects = Vec::new();
    if !run.active() && run.state != RunState::Finished {
        return effects;
    }
    let stale = |job: Option<u64>| job.is_some_and(|t| now.saturating_sub(t) > JOB_SECS);
    // Messages wait for their conversation; one at a time per conversation, oldest first.
    let mut served = BTreeSet::new();
    for o in run.outbox.iter_mut() {
        if !served.insert(o.agent.clone()) {
            continue;
        }
        if stale(o.sending) {
            o.sending = None;
        }
        let seen = world.agents.get(&o.agent).copied().unwrap_or_default();
        if o.sending.is_none() && seen.ready && !seen.exited {
            o.sending = Some(now);
            effects.push(Effect::Deliver { agent: o.agent.clone(), text: o.text.clone() });
        }
    }
    let exited: Vec<String> = run
        .outbox
        .iter()
        .filter(|o| world.agents.get(&o.agent).is_some_and(|s| s.exited))
        .map(|o| o.agent.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|a| run.resumed.get(a).is_none_or(|t| now.saturating_sub(*t) > 120))
        .collect();
    for agent in exited {
        run.resumed.insert(agent.clone(), now);
        effects.push(Effect::Resume { agent });
    }
    if let Some(mtime) = world.plan_mtime
        && mtime > run.plan_seen
        && run.active()
    {
        run.plan_seen = mtime;
        effects.push(Effect::ReadPlan);
    }
    match run.state {
        RunState::Planning => {
            if run.planner.is_none() && run.planner_job.is_none() {
                run.planner_job = Some(now);
                effects.push(Effect::StartPlanner);
            }
        }
        RunState::Paused => {
            if run.pause == Some(PauseReason::Budget) && day_of(now) != run.day {
                run.day = day_of(now);
                run.turns_today = 0;
                let mut more = Vec::new();
                run.resume(&mut more);
                effects.extend(more);
            }
        }
        RunState::Running => {
            if run.run_branch.is_none() && !run.plain {
                if run.branch_job.is_none() || stale(run.branch_job) {
                    run.branch_job = Some(now);
                    effects.push(Effect::CreateRunBranch);
                }
                return effects;
            }
            schedule(run, world, &mut effects);
        }
        _ => {}
    }
    effects
}

fn schedule(run: &mut Run, world: &World, effects: &mut Vec<Effect>) {
    let now = world.now;
    let stale = |job: Option<u64>| job.is_some_and(|t| now.saturating_sub(t) > JOB_SECS);
    for i in 0..run.subgoals.len() {
        let sg = &run.subgoals[i];
        let seen = sg.agent.as_ref().and_then(|a| world.agents.get(a)).copied();
        match sg.state {
            SubState::Starting if stale(sg.job) => run.fail(i, "The session did not start in time.".into(), effects),
            SubState::Working => {
                let waiting_message = sg.agent.as_ref().is_some_and(|a| run.outbox.iter().any(|o| &o.agent == a));
                match seen {
                    Some(s) if s.exited && !waiting_message => run.fail(i, "The session ended before its goal was met.".into(), effects),
                    Some(s) if run.has_goal_command() && s.ready && !waiting_message && s.idle_for >= STALL_SECS && sg.note.is_none() => {
                        run.fail(i, "The session stopped without reaching its goal.".into(), effects)
                    }
                    _ => {}
                }
            }
            SubState::Checking if sg.job.is_none() || stale(sg.job) => {
                let sg = &mut run.subgoals[i];
                match sg.item.check.clone() {
                    Some(command) => {
                        sg.job = Some(now);
                        effects.push(Effect::Check { id: sg.item.id.clone(), command });
                    }
                    None => {
                        sg.state = SubState::Merging;
                        sg.job = None;
                    }
                }
            }
            _ => {}
        }
        let sg = &mut run.subgoals[i];
        if sg.state == SubState::Merging && (sg.job.is_none() || stale(sg.job)) {
            sg.job = Some(now);
            effects.push(Effect::Merge { id: sg.item.id.clone() });
        }
    }
    if run.lead.is_none() && run.subgoals.iter().all(|s| s.state.settled()) {
        match run.check.clone() {
            Some(command) if run.final_check.is_none() => {
                if run.final_job.is_none() || stale(run.final_job) {
                    run.final_job = Some(now);
                    effects.push(Effect::FinalCheck { command });
                }
            }
            _ => {
                run.state = RunState::Finished;
                effects.push(Effect::Journal("Every sub-goal is done; ready for a pull request.".into()));
            }
        }
        return;
    }
    let budget_left = run.budget_turns == 0 || run.turns_today < run.budget_turns || run.day != day_of(now);
    let mut active = run.subgoals.iter().filter(|s| s.state.active()).count() as u32;
    for i in 0..run.subgoals.len() {
        if active >= run.parallel.max(1) || !budget_left {
            break;
        }
        if run.subgoals[i].state != SubState::Waiting || !run.deps_done(&run.subgoals[i]) {
            continue;
        }
        if let Some(why) = run.cannot_run(&run.subgoals[i]) {
            let sg = &mut run.subgoals[i];
            sg.state = SubState::Blocked;
            sg.failure = Some(why.clone());
            effects.push(Effect::Journal(format!("{} is blocked: {why}", sg.item.id)));
            continue;
        }
        let sg = &mut run.subgoals[i];
        sg.state = SubState::Starting;
        sg.attempt += 1;
        sg.job = Some(now);
        active += 1;
        effects.push(Effect::Start { id: sg.item.id.clone() });
    }
}

/// `text` on one line, at most `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max { flat } else { format!("{}…", flat.chars().take(max).collect::<String>()) }
}

#[cfg(test)]
mod tests;
