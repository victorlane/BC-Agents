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

/// A short name for a run to head its card with: [`name_of`] its goal.
pub fn name(run: &Run) -> String {
    name_of(&run.goal)
}

/// A short, readable name for a goal prompt: its first sentence, without a lead-in such as "You will" or "Please",
/// capitalised and cut at a word near [`NAME_MAX`] characters. Prompts are written to an agent, often as one long
/// run-on line, so the run's own title (the first 60 characters) reads as a fragment.
pub fn name_of(goal: &str) -> String {
    const LEAD_INS: [&str; 13] = [
        "you will ", "you are going to ", "you should ", "please ", "i want you to ", "i'd like you to ", "can you ",
        "could you ", "help me ", "your task is to ", "your job is to ", "the goal is to ", "goal: ",
    ];
    let mut first = goal.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    loop {
        let Some(lead) = LEAD_INS.iter().find(|p| first.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p))) else { break };
        first = first[lead.len()..].trim_start();
    }
    let sentence = [". ", "? ", "! ", ": ", "; "].iter().filter_map(|end| first.find(end)).min().map_or(first, |i| &first[..i]);
    let text = sentence.trim().trim_end_matches(['.', '!', '?', ':', ';', ',']).trim();
    if text.is_empty() {
        return "Untitled goal".into();
    }
    let mut chars = text.chars();
    let mut name: String = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    name.extend(chars);
    if name.chars().count() <= NAME_MAX {
        return name;
    }
    let cut: String = name.chars().take(NAME_MAX).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > NAME_MAX / 2 => &cut[..i],
        _ => cut.as_str(),
    };
    format!("{}…", cut.trim_end_matches([',', ';', ':', '-', ' ']))
}

/// The longest [`name_of`] before it is cut (the ellipsis comes on top).
pub const NAME_MAX: usize = 48;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_a_short_first_sentence_without_the_lead_in() {
        assert_eq!(
            name_of("You will find flights for two people following the given wishes and constraints. Use flywizz MCP."),
            "Find flights for two people following the given…"
        );
        assert_eq!(name_of("please add dark mode to the settings page"), "Add dark mode to the settings page");
        assert_eq!(name_of("\n\n  Ship the importer.\nMore detail"), "Ship the importer");
        assert_eq!(name_of("Goal: make CI green; then release"), "Make CI green");
        assert_eq!(name_of("   "), "Untitled goal");
        let long = "x".repeat(80);
        assert_eq!(name_of(&long).chars().count(), NAME_MAX + 1, "no space to cut at: a hard cut plus the ellipsis");
        assert!(name_of(&"wörd ".repeat(20)).ends_with('…'), "multi-byte text is cut on a char boundary");
    }
}
