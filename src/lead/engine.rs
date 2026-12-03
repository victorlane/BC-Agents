//! A Lead as a pure state machine. [`apply`] takes what happened (a turn of the Lead ended, a shift started, the user
//! approved a request, CI changed) and changes the [`Lead`]; [`next`] looks at the Lead and the world as they are
//! (its conversation, its workers, the clock) and claims the work that is due: start a shift, hand a shift over,
//! deliver the events that wake the Lead, pause for the budget, stop at the deadline. Neither touches files, Git or
//! tmux: the driver (`driver.rs`) carries the effects out and reports back with events. The Lead is saved as
//! `state.json` (its rules as `rules.json`) in its run folder, so it survives crashes and restarts.

pub use crate::goals::engine::{Outgoing, Seen};
use crate::goals::engine::{day_of, one_line};
use serde::{Deserialize, Serialize};

/// A claimed shift start not reported back in this long is given up.
pub const JOB_SECS: u64 = 15 * 60;
/// A shift asked for its handoff is ended after this long, written or not.
pub const HANDOFF_SECS: u64 = 20 * 60;
/// After a shift failed to start, or its conversation ended within [`SHORT_SHIFT`], the next one waits this long.
pub const RESTART_SECS: u64 = 5 * 60;
pub const SHORT_SHIFT: u64 = 120;
/// How often the Lead's pull requests are asked for their CI state.
pub const CI_EVERY: u64 = 5 * 60;
/// How often the Lead's task source is asked for new items.
pub const SOURCE_EVERY: u64 = 10 * 60;

/// The Lead's limits, kept in the run folder as `rules.json` (the user may edit it; the Lead may only read it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    /// Workers at once (the sub-goals running side by side in the Lead's Goals run).
    pub max_workers: u32,
    /// Turns a day (UTC), the Lead's and its workers' together; 0 is no limit.
    pub daily_turns: u32,
    /// Other accounts to move to when the daily budget is used up. Switching is a hook that is not built yet
    /// (`driver::switch_account`): with accounts listed BC Agents tries them, then waits for the reset like without.
    pub accounts: Vec<String>,
    /// Unix seconds: the Lead stops then.
    pub deadline: Option<u64>,
    /// A fresh shift starts when the Lead's context (the tokens of its last request, from Claude's transcript)
    /// reaches this.
    pub context_tokens: u64,
    /// When the context is not known (Codex, or no usage in the transcript yet): a fresh shift after this many turns.
    pub shift_turns: u32,
    /// A fresh shift at least this often; 0 is never by time.
    pub shift_hours: u32,
    /// A scheduled check-in this often when nothing else woke the Lead; 0 is none.
    pub checkin_hours: u32,
    /// The Lead's `/goal` says "or stop after this many turns".
    pub goal_turns: u32,
    /// Finish the Lead once every work item of the plan is done or dropped and nothing waits.
    pub stop_when_done: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            max_workers: 2,
            daily_turns: 0,
            accounts: Vec::new(),
            deadline: None,
            context_tokens: 150_000,
            shift_turns: 80,
            shift_hours: 8,
            checkin_hours: 4,
            goal_turns: 25,
            stop_when_done: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeadState {
    Running,
    Paused,
    Stopped,
    Finished,
}

impl LeadState {
    pub fn label(self) -> &'static str {
        match self {
            LeadState::Running => "running",
            LeadState::Paused => "paused",
            LeadState::Stopped => "stopped",
            LeadState::Finished => "finished",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    User,
    /// The daily budget is used up: it goes on at the next UTC day, or when the user approves more.
    Budget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Its conversation is being started.
    Starting,
    Working,
    /// Asked to write handoff.md and stop.
    HandingOff,
    Ended,
}

/// One conversation of the Lead. A fresh one reads plan.md, journal.md and handoff.md instead of a long context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shift {
    pub n: u32,
    pub phase: Phase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub started_at: u64,
    #[serde(default)]
    pub turns: u32,
    /// The tokens of the last request (Claude's usage), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_handoff: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// Why it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
}

impl Shift {
    pub fn live(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Working | Phase::HandingOff)
    }
}

/// What wakes the Lead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Wake {
    Worker { item: String, what: String },
    Approval { id: String, approved: bool, what: String },
    Ci { pr: String, state: String },
    Task { source: String, id: String, title: String },
    CheckIn,
    User { text: String },
    Resumed,
}

impl Wake {
    /// One line for the message that wakes the Lead.
    pub fn line(&self) -> String {
        match self {
            Wake::Worker { item, what } => format!("Worker {item}: {what}"),
            Wake::Approval { id, approved, what } => {
                format!("The user {} request {id} ({what}).", if *approved { "approved" } else { "denied" })
            }
            Wake::Ci { pr, state } => format!("CI of {pr} is now {state}."),
            Wake::Task { source, id, title } => format!("A new item in {source}: {id} {title}"),
            Wake::CheckIn => "Scheduled check-in: look at your workers and the plan.".into(),
            Wake::User { text } => format!("The user says: {}", text.trim()),
            Wake::Resumed => "The user resumed you after a pause.".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub at: u64,
    #[serde(flatten)]
    pub wake: Wake,
}

/// What the Lead must ask the user for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    /// Merge `branch` (the Lead's run branch) into `into` (the project's main branch).
    MergeMain { branch: String, into: String },
    /// Close item `item` of task source `source`.
    CloseTask { source: String, item: String },
    /// Spend `turns` more today than the daily budget.
    Budget { turns: u32 },
}

impl Ask {
    pub fn label(&self) -> String {
        match self {
            Ask::MergeMain { branch, into } => format!("merge {branch} into {into}"),
            Ask::CloseTask { source, item } => format!("close {item} in {source}"),
            Ask::Budget { turns } => format!("spend {turns} more turns today, past the daily budget"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Pending,
    Approved,
    Denied,
    /// Approved and done (an approval counts once).
    Used,
    /// A request for more budget that a new day made moot.
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub ask: Ask,
    #[serde(default)]
    pub why: String,
    pub decision: Decision,
    pub asked_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Todo,
    Working,
    Review,
    Done,
    Blocked,
    Dropped,
}

impl ItemStatus {
    pub fn label(self) -> &'static str {
        match self {
            ItemStatus::Todo => "todo",
            ItemStatus::Working => "working",
            ItemStatus::Review => "review",
            ItemStatus::Done => "done",
            ItemStatus::Blocked => "blocked",
            ItemStatus::Dropped => "dropped",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        Ok(match text.trim().to_lowercase().as_str() {
            "todo" => ItemStatus::Todo,
            "working" => ItemStatus::Working,
            "review" => ItemStatus::Review,
            "done" => ItemStatus::Done,
            "blocked" => ItemStatus::Blocked,
            "dropped" => ItemStatus::Dropped,
            other => return Err(format!("{other:?} is not a status: todo, working, review, done, blocked or dropped")),
        })
    }

    fn settled(self) -> bool {
        matches!(self, ItemStatus::Done | ItemStatus::Dropped)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Milestone {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub status: ItemStatus,
    /// Who works on it: `lead`, `user`, or a worker's conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The Lead's plan: kept in state.json, written out as plan.md for the Lead and for people.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    #[serde(default)]
    pub items: Vec<WorkItem>,
}

impl Plan {
    /// (done or dropped, all) items of milestone `id` (`None`: items in no milestone).
    pub fn progress(&self, id: Option<&str>) -> (usize, usize) {
        let items: Vec<&WorkItem> = self.items.iter().filter(|i| i.milestone.as_deref() == id).collect();
        (items.iter().filter(|i| i.status.settled()).count(), items.len())
    }

    /// The first milestone with open items, or with none yet.
    pub fn current(&self) -> Option<&Milestone> {
        self.milestones.iter().find(|m| {
            let (done, all) = self.progress(Some(&m.id));
            all == 0 || done < all
        })
    }

    pub fn all_done(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|i| i.status.settled())
    }

    /// plan.md's text.
    pub fn markdown(&self, title: &str) -> String {
        let mut out = format!("# Plan: {title}\n\nWritten by BC Agents from the Lead's plan; change it with `bca lead plan …`, not by editing this file.\n");
        let item_line = |i: &WorkItem| {
            let mut line = format!("- [{}] {} — {} (status: {}", if i.status.settled() { "x" } else { " " }, i.id, i.title, i.status.label());
            if let Some(o) = &i.owner {
                line.push_str(&format!(", owner: {o}"));
            }
            if let Some(b) = &i.branch {
                line.push_str(&format!(", branch: {b}"));
            }
            line.push(')');
            if let Some(n) = &i.note {
                line.push_str(&format!("\n  {}", one_line(n, 400)));
            }
            line.push('\n');
            line
        };
        for m in &self.milestones {
            let (done, all) = self.progress(Some(&m.id));
            out.push_str(&format!("\n## {} — {} ({done}/{all} done)\n\n", m.id, m.title));
            for i in self.items.iter().filter(|i| i.milestone.as_deref() == Some(m.id.as_str())) {
                out.push_str(&item_line(i));
            }
        }
        let loose: Vec<&WorkItem> = self.items.iter().filter(|i| i.milestone.as_ref().is_none_or(|m| !self.milestones.iter().any(|x| &x.id == m))).collect();
        if !loose.is_empty() {
            out.push_str("\n## Other work items\n\n");
            for i in loose {
                out.push_str(&item_line(i));
            }
        }
        if self.milestones.is_empty() && self.items.is_empty() {
            out.push_str("\nNo milestones yet.\n");
        }
        out
    }
}

/// A worker as the Lead last saw it: one sub-goal of the Lead's Goals run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    pub item: String,
    /// The sub-goal's state label (`waiting`, `working`, `done`, `blocked`, …).
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub turns: u32,
    #[serde(default)]
    pub needs_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

impl Worker {
    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "starting" | "working" | "checking" | "merging")
    }
}

/// A pull request the Lead watches for CI changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrWatch {
    pub url: String,
    /// The last state read (`passing`, `failing`, `pending`, `no checks`, `merged`, `closed`); empty before the first.
    #[serde(default)]
    pub state: String,
}

impl PrWatch {
    fn open(&self) -> bool {
        !matches!(self.state.as_str(), "merged" | "closed")
    }
}

/// Where a Lead's work comes from when it was started on a task source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lead {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub project: String,
    /// The run folder: state.json, rules.json, plan.md, journal.md, handoff.md.
    pub folder: String,
    /// The Lead's agent command (`claude` or `codex`); its workers run the same.
    pub agent: String,
    /// Where it runs: `local` (this computer). Other machines are not supported yet.
    #[serde(default = "local")]
    pub machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceRef>,
    pub state: LeadState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<PauseReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub created_at: u64,
    /// The Goals run its workers are sub-goals of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_run: Option<String>,
    /// That run's branch (`bca/lead/<slug>`), where the workers' work is merged, and the branch it came from (the
    /// project's main branch, which only the user merges into).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift: Option<Shift>,
    /// Shifts started so far.
    #[serde(default)]
    pub shifts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_at: Option<u64>,
    /// Events that wait to wake the Lead.
    #[serde(default)]
    pub queue: Vec<Queued>,
    #[serde(default)]
    pub outbox: Vec<Outgoing>,
    #[serde(default)]
    pub approvals: Vec<Approval>,
    #[serde(default)]
    pub plan: Plan,
    #[serde(default)]
    pub workers: Vec<Worker>,
    /// Days since the epoch (UTC) that `turns_today` counts.
    #[serde(default)]
    pub day: u64,
    /// The Lead's own turns today.
    #[serde(default)]
    pub turns_today: u32,
    /// Turns past the daily budget the user approved today (or a switched account brought).
    #[serde(default)]
    pub extra_turns: u32,
    #[serde(default)]
    pub accounts_tried: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The Lead's turns over all shifts.
    #[serde(default)]
    pub turns: u32,
    /// When the next scheduled check-in is due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_wake: Option<u64>,
    #[serde(default)]
    pub prs: Vec<PrWatch>,
    #[serde(default)]
    pub ci_polled: u64,
    /// The task source items seen (new ones wake the Lead); the first reading only fills this.
    #[serde(default)]
    pub seen_items: Vec<String>,
    #[serde(default)]
    pub source_seeded: bool,
    #[serde(default)]
    pub source_polled: u64,
    /// The last thing that went wrong, shown on the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Kept in rules.json, not in state.json.
    #[serde(skip)]
    pub rules: Rules,
}

fn local() -> String {
    "local".into()
}

/// What the user, or the Lead with its tools, does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    Stop { why: String },
    /// The Lead says the goal is done (`bca lead done`).
    Finish { why: String },
    Approve { id: String },
    Deny { id: String },
    /// A message for the Lead, delivered when it can take input.
    Tell { text: String },
    Request { ask: Ask, why: String },
    /// An approved request was carried out.
    UseApproval { id: String },
    Milestone { id: String, title: String },
    Item {
        id: String,
        title: Option<String>,
        milestone: Option<String>,
        status: Option<ItemStatus>,
        owner: Option<String>,
        branch: Option<String>,
        note: Option<String>,
    },
    /// Wake the Lead at this time (Unix seconds).
    WakeAt { at: u64 },
    WatchPr { url: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    User(Action),
    ShiftStarted { agent: String },
    ShiftFailed { error: String },
    Delivered { agent: String, text: String },
    DeliverFailed { agent: String, text: String, error: String },
    /// A turn of the Lead's conversation ended; the context it used, when known.
    TurnEnded { agent: String, context_tokens: Option<u64> },
    AccountSwitched { account: String, result: Result<(), String> },
    CiRead { url: String, state: Result<String, String> },
    /// The task source's open items as (id, title).
    SourceRead(Result<Vec<(String, String)>, String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Start a fresh conversation for the Lead (the next shift).
    StartShift,
    Deliver { agent: String, text: String },
    /// End a conversation, keeping it resumable.
    End { agent: String },
    PauseWorkers,
    ResumeWorkers,
    StopWorkers,
    /// The hook for moving to another account (not built yet; see [`Rules::accounts`]).
    SwitchAccount { account: String },
    ReadCi { url: String },
    ReadSource,
    Journal(String),
}

/// The Lead's world as the scheduler sees it.
#[derive(Clone, Debug, Default)]
pub struct World {
    pub now: u64,
    /// The current shift's conversation (a missing record counts as exited).
    pub conversation: Option<Seen>,
    /// handoff.md's modification time (Unix seconds).
    pub handoff_mtime: Option<u64>,
    /// `STOP` is in the run folder.
    pub stop_file: bool,
    /// The Goals run's sub-goals, when it could be read.
    pub workers: Option<Vec<Worker>>,
    /// The workers' turns today.
    pub worker_turns_today: u32,
    /// The Goals run's (run branch, base) once made.
    pub run_branch: Option<(String, String)>,
}

impl Lead {
    pub fn active(&self) -> bool {
        matches!(self.state, LeadState::Running | LeadState::Paused)
    }

    pub fn has_goal_command(&self) -> bool {
        crate::agent::Kind::of_command(&self.agent) == crate::agent::Kind::Claude
    }

    fn live_agent(&self) -> Option<String> {
        self.shift.as_ref().filter(|s| s.live()).and_then(|s| s.agent.clone())
    }

    fn say(&mut self, agent: &str, text: String) {
        self.outbox.push(Outgoing { agent: agent.to_string(), text, sending: None });
    }

    fn wake(&mut self, now: u64, wake: Wake) {
        self.queue.push(Queued { at: now, wake });
    }

    fn roll_day(&mut self, now: u64, effects: &mut Vec<Effect>) {
        if self.day == day_of(now) {
            return;
        }
        self.day = day_of(now);
        self.turns_today = 0;
        self.extra_turns = 0;
        self.accounts_tried.clear();
        self.account = None;
        for a in self.approvals.iter_mut().filter(|a| a.decision == Decision::Pending && matches!(a.ask, Ask::Budget { .. })) {
            a.decision = Decision::Expired;
            a.decided_at = Some(now);
        }
        if self.state == LeadState::Paused && self.pause == Some(PauseReason::Budget) {
            effects.push(Effect::Journal("A new day: the budget is fresh, the Lead goes on.".into()));
            self.resume(now, effects);
        }
    }

    /// The turns one past-budget approval adds.
    pub fn budget_step(rules: &Rules) -> u32 {
        (rules.daily_turns / 2).max(10)
    }

    /// Turns spent today against the budget (the Lead's and its workers').
    pub fn spent(&self, worker_turns_today: u32) -> u32 {
        self.turns_today + worker_turns_today
    }

    /// The daily budget with what was approved past it; `None` without a budget.
    pub fn allowed(&self) -> Option<u32> {
        (self.rules.daily_turns > 0).then_some(self.rules.daily_turns + self.extra_turns)
    }

    fn pause(&mut self, reason: PauseReason, effects: &mut Vec<Effect>) {
        if self.state != LeadState::Running {
            return;
        }
        self.state = LeadState::Paused;
        self.pause = Some(reason);
        if let Some(agent) = self.live_agent().filter(|_| self.has_goal_command()) {
            self.say(&agent, "/goal clear".into());
        }
        effects.push(Effect::PauseWorkers);
        effects.push(Effect::Journal(match reason {
            PauseReason::User => "Paused by the user.".into(),
            PauseReason::Budget => format!("Paused: today's budget of {} turns is used up.", self.allowed().unwrap_or(0)),
        }));
    }

    fn resume(&mut self, now: u64, effects: &mut Vec<Effect>) {
        if self.state != LeadState::Paused {
            return;
        }
        self.state = LeadState::Running;
        self.pause = None;
        effects.push(Effect::ResumeWorkers);
        self.wake(now, Wake::Resumed);
    }

    fn end_shift(&mut self, now: u64, why: &str, effects: &mut Vec<Effect>) {
        let Some(shift) = self.shift.as_mut().filter(|s| s.live()) else { return };
        shift.phase = Phase::Ended;
        shift.ended_at = Some(now);
        shift.end = Some(why.to_string());
        let n = shift.n;
        if let Some(agent) = shift.agent.clone() {
            self.outbox.retain(|o| o.agent != agent);
            effects.push(Effect::End { agent });
        }
        effects.push(Effect::Journal(format!("Shift {n} ended: {why}.")));
    }

    fn halt(&mut self, state: LeadState, why: &str, now: u64, effects: &mut Vec<Effect>) {
        if !self.active() {
            return;
        }
        self.end_shift(now, why, effects);
        self.outbox.clear();
        self.state = state;
        self.pause = None;
        self.stop_reason = Some(why.to_string());
        effects.push(Effect::StopWorkers);
        effects.push(Effect::Journal(format!("{}: {why}.", if state == LeadState::Finished { "Finished" } else { "Stopped" })));
    }

    fn begin_shift(&mut self, now: u64, effects: &mut Vec<Effect>) {
        self.shifts += 1;
        self.shift = Some(Shift {
            n: self.shifts,
            phase: Phase::Starting,
            agent: None,
            started_at: now,
            turns: 0,
            context_tokens: None,
            asked_handoff: None,
            ended_at: None,
            end: None,
        });
        self.restart_at = None;
        effects.push(Effect::StartShift);
    }

    /// The approved, not yet used request to merge into `into`, or why there is none.
    pub fn merge_approval(&self, into: &str) -> Result<String, String> {
        let wanted = |a: &&Approval| matches!(&a.ask, Ask::MergeMain { into: i, .. } if i == into);
        if let Some(a) = self.approvals.iter().filter(wanted).find(|a| a.decision == Decision::Approved) {
            return Ok(a.id.clone());
        }
        Err(match self.approvals.iter().filter(wanted).find(|a| a.decision == Decision::Pending) {
            Some(a) => format!("Merging into {into} waits for the user's approval of request {}.", a.id),
            None => format!("Merging into {into} needs the user's approval: ask with bca lead request merge --why \"<why>\", and you will be woken with the answer."),
        })
    }

    /// The approved, not yet used request `id` to close a task, as (source, item).
    pub fn close_approval(&self, id: &str) -> Result<(String, String), String> {
        let a = self.approvals.iter().find(|a| a.id == id).ok_or_else(|| format!("No request {id}."))?;
        match (&a.ask, a.decision) {
            (Ask::CloseTask { source, item }, Decision::Approved) => Ok((source.clone(), item.clone())),
            (Ask::CloseTask { .. }, Decision::Pending) => Err(format!("Request {id} waits for the user's answer.")),
            (Ask::CloseTask { .. }, Decision::Denied) => Err(format!("The user denied request {id}.")),
            (Ask::CloseTask { .. }, _) => Err(format!("Request {id} was used already.")),
            _ => Err(format!("Request {id} is not about closing a task.")),
        }
    }

    pub fn pending(&self) -> impl Iterator<Item = &Approval> {
        self.approvals.iter().filter(|a| a.decision == Decision::Pending)
    }

    fn see_workers(&mut self, workers: Vec<Worker>, now: u64) {
        for w in &workers {
            let before = self.workers.iter().find(|o| o.item == w.item).cloned().unwrap_or_default();
            let status = match w.state.as_str() {
                "done" if before.state != "done" => {
                    self.wake(now, Wake::Worker { item: w.item.clone(), what: format!("done: its check passed and it was merged into your run branch{}", w.branch.as_ref().map(|b| format!(" (from {b})")).unwrap_or_default()) });
                    Some(ItemStatus::Done)
                }
                "blocked" if before.state != "blocked" => {
                    let why = w.failure.as_deref().map(|f| one_line(f, 300)).unwrap_or_else(|| "it failed twice".into());
                    self.wake(now, Wake::Worker { item: w.item.clone(), what: format!("blocked: {why}. Retry, change or skip it (bca goal retry|edit|skip).") });
                    Some(ItemStatus::Blocked)
                }
                "skipped" if before.state != "skipped" => Some(ItemStatus::Dropped),
                s if w.active() && before.state != s => Some(ItemStatus::Working),
                _ => None,
            };
            if w.needs_approval && !before.needs_approval {
                let who = w.agent.clone().unwrap_or_default();
                self.wake(now, Wake::Worker { item: w.item.clone(), what: format!("its conversation {who} waits for an approval (a tool call it wants to make). Look with bca read {who}; the user approves it in the app.") });
            }
            if let Some(item) = self.plan.items.iter_mut().find(|i| i.id == w.item) {
                if let Some(status) = status {
                    item.status = status;
                }
                if w.branch.is_some() {
                    item.branch = w.branch.clone();
                }
                if w.active() {
                    item.owner = w.agent.clone().or(item.owner.take());
                }
            }
        }
        self.workers = workers;
    }

    fn act(&mut self, action: Action, now: u64, effects: &mut Vec<Effect>) -> Result<(), String> {
        match action {
            Action::Pause => self.pause(PauseReason::User, effects),
            Action::Resume => {
                if self.state != LeadState::Paused {
                    return Err("Only a paused Lead can be resumed.".into());
                }
                // Resuming past the budget is approving more turns for today.
                if self.pause == Some(PauseReason::Budget) {
                    let asked = self.pending().find(|a| matches!(a.ask, Ask::Budget { .. })).map(|a| a.id.clone());
                    match asked {
                        Some(id) => self.decide(&id, true, now, effects),
                        None => {
                            self.extra_turns += Self::budget_step(&self.rules);
                            self.resume(now, effects);
                        }
                    }
                    return Ok(());
                }
                effects.push(Effect::Journal("Resumed by the user.".into()));
                self.resume(now, effects);
            }
            Action::Stop { why } => self.halt(LeadState::Stopped, if why.trim().is_empty() { "stopped by the user" } else { why.trim() }, now, effects),
            Action::Finish { why } => self.halt(LeadState::Finished, if why.trim().is_empty() { "the Lead says the goal is done" } else { why.trim() }, now, effects),
            Action::Approve { id } | Action::Deny { id } if !self.approvals.iter().any(|a| a.id == id && a.decision == Decision::Pending) => {
                return Err(format!("No pending request {id}."));
            }
            Action::Approve { id } => self.decide(&id, true, now, effects),
            Action::Deny { id } => self.decide(&id, false, now, effects),
            Action::Tell { text } => {
                if text.trim().is_empty() {
                    return Err("Say something first.".into());
                }
                self.wake(now, Wake::User { text });
            }
            Action::Request { ask, why } => {
                if !self.active() {
                    return Err("The Lead has ended.".into());
                }
                if self.pending().any(|a| a.ask == ask) {
                    return Ok(());
                }
                let id = format!("a{}", self.approvals.len() + 1);
                effects.push(Effect::Journal(format!("Asked the user ({id}): {}{}", ask.label(), if why.trim().is_empty() { String::new() } else { format!(" — {}", one_line(&why, 300)) })));
                self.approvals.push(Approval { id, ask, why, decision: Decision::Pending, asked_at: now, decided_at: None });
            }
            Action::UseApproval { id } => {
                let a = self.approvals.iter_mut().find(|a| a.id == id).ok_or_else(|| format!("No request {id}."))?;
                if a.decision != Decision::Approved {
                    return Err(format!("Request {id} is not approved."));
                }
                a.decision = Decision::Used;
            }
            Action::Milestone { id, title } => {
                check_id(&id)?;
                if title.trim().is_empty() {
                    return Err("A milestone needs a title.".into());
                }
                match self.plan.milestones.iter_mut().find(|m| m.id == id) {
                    Some(m) => m.title = title.trim().to_string(),
                    None => self.plan.milestones.push(Milestone { id, title: title.trim().to_string() }),
                }
            }
            Action::Item { id, title, milestone, status, owner, branch, note } => {
                check_id(&id)?;
                if let Some(m) = milestone.as_deref().filter(|m| !m.is_empty())
                    && !self.plan.milestones.iter().any(|x| x.id == m)
                {
                    return Err(format!("No milestone {m}; add it with bca lead plan milestone {m} \"<title>\"."));
                }
                let empty = |v: Option<String>| v.map(|s| s.trim().to_string());
                let found = self.plan.items.iter().position(|i| i.id == id);
                let i = match found {
                    Some(i) => i,
                    None => {
                        let title = title.clone().filter(|t| !t.trim().is_empty()).ok_or_else(|| format!("New item {id} needs --title."))?;
                        self.plan.items.push(WorkItem { id: id.clone(), title: title.trim().to_string(), milestone: None, status: ItemStatus::Todo, owner: None, branch: None, note: None });
                        self.plan.items.len() - 1
                    }
                };
                let item = &mut self.plan.items[i];
                if let Some(t) = empty(title).filter(|t| !t.is_empty()) {
                    item.title = t;
                }
                if let Some(m) = empty(milestone) {
                    item.milestone = (!m.is_empty()).then_some(m);
                }
                if let Some(s) = status {
                    item.status = s;
                }
                if let Some(o) = empty(owner) {
                    item.owner = (!o.is_empty()).then_some(o);
                }
                if let Some(b) = empty(branch) {
                    item.branch = (!b.is_empty()).then_some(b);
                }
                if let Some(n) = empty(note) {
                    item.note = (!n.is_empty()).then_some(n);
                }
            }
            Action::WakeAt { at } => self.next_wake = Some(at),
            Action::WatchPr { url } => {
                if !self.prs.iter().any(|p| p.url == url) {
                    self.prs.push(PrWatch { url, state: String::new() });
                }
            }
        }
        Ok(())
    }

    fn decide(&mut self, id: &str, approved: bool, now: u64, effects: &mut Vec<Effect>) {
        let Some(a) = self.approvals.iter_mut().find(|a| a.id == id && a.decision == Decision::Pending) else { return };
        a.decision = if approved { Decision::Approved } else { Decision::Denied };
        a.decided_at = Some(now);
        let (ask, what) = (a.ask.clone(), a.ask.label());
        effects.push(Effect::Journal(format!("The user {} {id}: {what}.", if approved { "approved" } else { "denied" })));
        if let (Ask::Budget { turns }, true) = (&ask, approved) {
            self.extra_turns += turns;
            if self.pause == Some(PauseReason::Budget) {
                self.resume(now, effects);
            }
            // A budget answer only matters to BC Agents; the Lead hears that it goes on.
            return;
        }
        if matches!(ask, Ask::Budget { .. }) {
            return;
        }
        self.wake(now, Wake::Approval { id: id.to_string(), approved, what });
    }
}

fn check_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err(format!("{id:?} must be 1-40 lowercase letters, digits or dashes.")) }
}

/// Applies `event`; returns what must happen at once. An action that cannot be done is an `Err` and changes nothing.
pub fn apply(lead: &mut Lead, event: Event, now: u64) -> Result<Vec<Effect>, String> {
    let mut effects = Vec::new();
    match event {
        Event::User(action) => {
            let mut changed = lead.clone();
            changed.act(action, now, &mut effects)?;
            *lead = changed;
        }
        Event::ShiftStarted { agent } => {
            let starting = lead.shift.as_ref().is_some_and(|s| s.phase == Phase::Starting);
            if !starting || !lead.active() {
                effects.push(Effect::End { agent });
                return Ok(effects);
            }
            let mut text = super::brief(lead);
            if !lead.queue.is_empty() {
                text.push_str("\n\nWhat happened since the last shift:\n");
                text.push_str(&wake_lines(&lead.queue));
                lead.queue.clear();
            }
            let shift = lead.shift.as_mut().expect("checked above");
            shift.agent = Some(agent.clone());
            shift.phase = Phase::Working;
            shift.started_at = now;
            let n = shift.n;
            lead.error = None;
            lead.say(&agent, text);
            if lead.has_goal_command() {
                let goal = super::goal_text(lead);
                lead.say(&agent, goal);
            }
            effects.push(Effect::Journal(format!("Shift {n} started in {agent}.")));
        }
        Event::ShiftFailed { error } => {
            if let Some(shift) = lead.shift.as_mut().filter(|s| s.phase == Phase::Starting) {
                shift.phase = Phase::Ended;
                shift.ended_at = Some(now);
                shift.end = Some(format!("did not start: {error}"));
            }
            lead.restart_at = Some(now + RESTART_SECS);
            lead.error = Some(format!("The Lead's conversation did not start: {error}"));
            effects.push(Effect::Journal(lead.error.clone().unwrap_or_default()));
        }
        Event::Delivered { agent, text } => {
            if let Some(i) = lead.outbox.iter().position(|o| o.agent == agent && o.text == text) {
                lead.outbox.remove(i);
            }
        }
        Event::DeliverFailed { agent, text, error } => {
            if let Some(o) = lead.outbox.iter_mut().find(|o| o.agent == agent && o.text == text) {
                o.sending = None;
            }
            lead.error = Some(format!("Could not send to {agent}: {error}"));
        }
        Event::TurnEnded { agent, context_tokens } => {
            let Some(shift) = lead.shift.as_mut().filter(|s| s.live() && s.agent.as_deref() == Some(agent.as_str())) else {
                return Ok(effects);
            };
            shift.turns += 1;
            if context_tokens.is_some() {
                shift.context_tokens = context_tokens;
            }
            lead.roll_day(now, &mut effects);
            lead.turns_today += 1;
            lead.turns += 1;
        }
        Event::AccountSwitched { account, result } => match result {
            Ok(()) => {
                lead.account = Some(account.clone());
                lead.extra_turns += lead.rules.daily_turns;
                effects.push(Effect::Journal(format!("Moved to account {account} for the rest of today.")));
            }
            Err(e) => effects.push(Effect::Journal(format!("Could not move to account {account}: {e}"))),
        },
        Event::CiRead { url, state } => match state {
            Ok(state) => {
                let Some(pr) = lead.prs.iter_mut().find(|p| p.url == url) else { return Ok(effects) };
                if pr.state != state {
                    let first = pr.state.is_empty();
                    pr.state = state.clone();
                    if !first || matches!(state.as_str(), "failing" | "merged" | "closed") {
                        lead.wake(now, Wake::Ci { pr: url, state });
                    }
                }
            }
            Err(e) => lead.error = Some(format!("Could not read the CI of {url}: {e}")),
        },
        Event::SourceRead(Ok(items)) => {
            let source = lead.source.as_ref().map(|s| s.name.clone()).unwrap_or_default();
            for (id, title) in items {
                if lead.seen_items.contains(&id) {
                    continue;
                }
                lead.seen_items.push(id.clone());
                if lead.source_seeded {
                    lead.wake(now, Wake::Task { source: source.clone(), id, title });
                }
            }
            lead.source_seeded = true;
        }
        Event::SourceRead(Err(e)) => lead.error = Some(format!("Could not read the task source: {e}")),
    }
    Ok(effects)
}

/// The queued events as the lines of a message.
pub fn wake_lines(queue: &[Queued]) -> String {
    queue.iter().map(|q| format!("- {}\n", q.wake.line())).collect()
}

/// Claims the work that is due now and returns it; claims are recorded in `lead`, so calling it again before the
/// work is reported back gives nothing new.
pub fn next(lead: &mut Lead, world: &World) -> Vec<Effect> {
    let now = world.now;
    let mut effects = Vec::new();
    if !lead.active() {
        return effects;
    }
    if world.stop_file {
        lead.halt(LeadState::Stopped, "the STOP file is in the run folder", now, &mut effects);
        return effects;
    }
    if let Some(deadline) = lead.rules.deadline
        && now >= deadline
    {
        lead.halt(LeadState::Stopped, "the deadline passed", now, &mut effects);
        return effects;
    }
    // Messages wait for the conversation to take input; one at a time, oldest first.
    if let Some(o) = lead.outbox.first_mut() {
        let seen = if lead.shift.as_ref().and_then(|s| s.agent.as_deref()) == Some(o.agent.as_str()) { world.conversation.unwrap_or_default() } else { Seen::default() };
        if o.sending.is_some_and(|t| now.saturating_sub(t) > JOB_SECS) {
            o.sending = None;
        }
        if o.sending.is_none() && seen.ready && !seen.exited {
            o.sending = Some(now);
            effects.push(Effect::Deliver { agent: o.agent.clone(), text: o.text.clone() });
        }
    }
    if let Some(workers) = world.workers.clone() {
        lead.see_workers(workers, now);
    }
    if let Some((branch, base)) = world.run_branch.clone() {
        lead.run_branch = Some(branch);
        lead.base = Some(base);
    }
    lead.roll_day(now, &mut effects);
    if lead.state != LeadState::Running {
        return effects;
    }
    if let Some(allowed) = lead.allowed()
        && lead.spent(world.worker_turns_today) >= allowed
    {
        if let Some(account) = lead.rules.accounts.iter().find(|a| !lead.accounts_tried.contains(a)).cloned() {
            lead.accounts_tried.push(account.clone());
            effects.push(Effect::SwitchAccount { account });
            return effects;
        }
        lead.pause(PauseReason::Budget, &mut effects);
        if !lead.pending().any(|a| matches!(a.ask, Ask::Budget { .. })) {
            let turns = Lead::budget_step(&lead.rules);
            let mut more = Vec::new();
            let _ = lead.act(Action::Request { ask: Ask::Budget { turns }, why: "Today's budget is used up; without this the Lead waits for tomorrow (UTC).".into() }, now, &mut more);
            effects.extend(more);
        }
        return effects;
    }
    let every = u64::from(lead.rules.checkin_hours) * 3600;
    match lead.next_wake {
        Some(at) if now >= at => {
            lead.wake(now, Wake::CheckIn);
            lead.next_wake = (every > 0).then_some(now + every);
        }
        None if every > 0 => lead.next_wake = Some(now + every),
        _ => {}
    }
    if lead.prs.iter().any(PrWatch::open) && now.saturating_sub(lead.ci_polled) >= CI_EVERY {
        lead.ci_polled = now;
        effects.extend(lead.prs.iter().filter(|p| p.open()).map(|p| Effect::ReadCi { url: p.url.clone() }));
    }
    if lead.source.is_some() && now.saturating_sub(lead.source_polled) >= SOURCE_EVERY {
        lead.source_polled = now;
        effects.push(Effect::ReadSource);
    }
    if lead.rules.stop_when_done && lead.plan.all_done() && !lead.workers.iter().any(Worker::active) && lead.pending().next().is_none() && lead.queue.is_empty() {
        lead.halt(LeadState::Finished, "every work item is done", now, &mut effects);
        return effects;
    }
    shifts(lead, world, &mut effects);
    effects
}

/// Why the shift should hand over now, if it should.
fn rotation_due(lead: &Lead, shift: &Shift, now: u64) -> Option<String> {
    let rules = &lead.rules;
    match shift.context_tokens {
        Some(tokens) if rules.context_tokens > 0 && tokens >= rules.context_tokens => {
            return Some(format!("its context reached {tokens} tokens"));
        }
        None if rules.shift_turns > 0 && shift.turns >= rules.shift_turns => return Some(format!("it took {} turns", shift.turns)),
        _ => {}
    }
    (rules.shift_hours > 0 && now.saturating_sub(shift.started_at) >= u64::from(rules.shift_hours) * 3600).then(|| format!("it ran {} hours", rules.shift_hours))
}

fn shifts(lead: &mut Lead, world: &World, effects: &mut Vec<Effect>) {
    let now = world.now;
    let Some(shift) = lead.shift.clone().filter(Shift::live) else {
        let first = lead.shifts == 0;
        if (first || !lead.queue.is_empty()) && lead.restart_at.is_none_or(|t| now >= t) {
            lead.begin_shift(now, effects);
        }
        return;
    };
    let seen = world.conversation.unwrap_or_default();
    let agent = shift.agent.clone().unwrap_or_default();
    let message_waits = lead.outbox.iter().any(|o| o.agent == agent);
    match shift.phase {
        Phase::Starting => {
            if now.saturating_sub(shift.started_at) > JOB_SECS {
                lead.end_shift(now, "its conversation did not start in time", effects);
                lead.restart_at = Some(now + RESTART_SECS);
            }
        }
        Phase::Working => {
            if seen.exited && !message_waits {
                lead.end_shift(now, "its conversation ended", effects);
                if now.saturating_sub(shift.started_at) < SHORT_SHIFT {
                    lead.restart_at = Some(now + RESTART_SECS);
                }
                return;
            }
            if let Some(why) = rotation_due(lead, &shift, now) {
                if let Some(s) = lead.shift.as_mut() {
                    s.phase = Phase::HandingOff;
                    s.asked_handoff = Some(now);
                }
                if lead.has_goal_command() {
                    lead.say(&agent, "/goal clear".into());
                }
                let text = super::handoff_request(lead, &why);
                lead.say(&agent, text);
                effects.push(Effect::Journal(format!("Shift {} hands over: {why}.", shift.n)));
                return;
            }
            if !lead.queue.is_empty() && !message_waits && seen.ready {
                let text = format!(
                    "BC Agents woke you:\n{}\nHandle this (bca lead plan show, bca goal status, bca changes …), update the plan and the journal, then end your turn; you will be woken again when something happens.",
                    wake_lines(&lead.queue)
                );
                lead.queue.clear();
                lead.say(&agent, text);
                if lead.has_goal_command() {
                    let goal = super::goal_text(lead);
                    lead.say(&agent, goal);
                }
            }
        }
        Phase::HandingOff => {
            let asked = shift.asked_handoff.unwrap_or(now);
            let written = world.handoff_mtime.is_some_and(|m| m >= asked);
            let finished = written && seen.ready && !message_waits;
            let late = now.saturating_sub(asked) > HANDOFF_SECS;
            if finished || late || seen.exited {
                let why = if written { "handed over" } else { "handed over without writing handoff.md" };
                lead.end_shift(now, why, effects);
                lead.begin_shift(now, effects);
            }
        }
        Phase::Ended => {}
    }
}

#[cfg(test)]
mod tests;
