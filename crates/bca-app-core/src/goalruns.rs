//! Goal runs in the app (`bca::goals`): the Goals page's data and actions, and the watcher's [`GoalWatcher`], which
//! drives a run in the background whenever work is due on it (a conversation ready for its `/goal`, a stalled
//! session, the next day's budget), so runs go on headless as long as the app runs, and after a restart.

use crate::config::Config;
use bca::agent::Agent;
use bca::goals::{driver, store};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use bca::goals::driver::NewGoal;
pub use bca::goals::engine::{Action, Run, RunState, SubGoal, SubState};

/// How often the watcher looks at the runs.
const EVERY: Duration = Duration::from_secs(2);

/// Runs a driver thread is working on now: one thread per run from this app.
static DRIVING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Drives run `id` on a thread of its own unless one already does (the driver's own lock also keeps a `bca goal`
/// process and this app from driving the same run at once).
pub fn kick(cfg: &Arc<Config>, id: &str) {
    if !DRIVING.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string()) {
        return;
    }
    let (cfg, id) = (Arc::clone(cfg), id.to_string());
    std::thread::spawn(move || {
        if let Err(e) = driver::drive(&cfg, &id) {
            store::journal(&cfg.home, &id, &format!("Driver stopped: {e}"));
        }
        DRIVING.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    });
}

#[derive(Default)]
pub struct GoalWatcher {
    last: Option<Instant>,
}

impl GoalWatcher {
    /// Called with the agent records (effective statuses) on every watcher round; looks every [`EVERY`].
    pub fn tick(&mut self, cfg: &Arc<Config>, records: &[Agent]) {
        if self.last.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        for run in store::list(&cfg.home).into_iter().filter(|r| r.active()) {
            if driver::has_work(&run, &driver::observe(&cfg.home, &run, records)) {
                kick(cfg, &run.id);
            }
        }
    }
}

/// Every run, newest first.
pub fn list(cfg: &Config) -> Vec<Run> {
    store::list(&cfg.home)
}

pub fn journal(cfg: &Config, id: &str) -> String {
    store::read_journal(&cfg.home, id)
}

/// Records a new goal and starts planning it.
pub fn create(cfg: &Arc<Config>, new: &NewGoal) -> Result<String, String> {
    let id = driver::create(&cfg.home, new)?;
    kick(cfg, &id);
    Ok(id)
}

pub fn act(cfg: &Arc<Config>, id: &str, action: Action) -> Result<(), String> {
    driver::act(cfg, id, action)?;
    kick(cfg, id);
    Ok(())
}

/// Blocking (git push and gh): run it off the UI thread.
pub fn open_pr(cfg: &Config, id: &str) -> Result<String, String> {
    driver::open_pr(cfg, id)
}

/// Sub-goals that wait for the user (blocked), as (run id, run title, sub-goal) for Waiting for You. A Lead's
/// workers are left out: their Lead hears of them and decides.
pub fn blocked(runs: &[Run]) -> Vec<(String, String, SubGoal)> {
    runs.iter()
        .filter(|r| r.active() && r.lead.is_none())
        .flat_map(|r| r.subgoals.iter().filter(|s| s.state == SubState::Blocked).map(move |s| (r.id.clone(), r.title.clone(), s.clone())))
        .collect()
}

/// A one-line summary of a run's state for lists.
pub fn summary(run: &Run) -> String {
    let done = run.subgoals.iter().filter(|s| s.state == SubState::Done).count();
    let state = bca::goals::cli::state_label(run);
    if run.subgoals.is_empty() { state.to_string() } else { format!("{state} · {done}/{} done", run.subgoals.len()) }
}

/// Why sub-goal `sg` cannot run with the run's agent, or that only the evaluator will judge it.
pub fn warning(run: &Run, sg: &SubGoal) -> Option<String> {
    run.cannot_run(sg).or_else(|| sg.item.check.is_none().then(|| "No check: trusted to the goal evaluator only.".to_string()))
}
