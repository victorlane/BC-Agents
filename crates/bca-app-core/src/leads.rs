//! Leads in the app (`bca::lead`): the Lead page's data and actions, and the watcher's [`LeadWatcher`], which drives a
//! Lead in the background whenever work is due on it (a shift to start or hand over, an event to deliver, a check-in,
//! CI or task source to read, the budget's next day), so Leads go on while the app runs, and after a restart.

use crate::config::Config;
use bca::agent::Agent;
use bca::lead::{driver, store};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use bca::lead::driver::NewLead;
pub use bca::lead::engine::{Action, Approval, Decision, ItemStatus, Lead, LeadState, PauseReason, Phase, Rules, SourceRef, Worker};

/// How often the watcher looks at the Leads.
const EVERY: Duration = Duration::from_secs(2);

/// Leads a driver thread works on now: one thread per Lead from this app.
static DRIVING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Drives Lead `id` on a thread of its own unless one already does (the driver's own lock also keeps a `bca lead`
/// process and this app from driving the same Lead at once).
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
pub struct LeadWatcher {
    last: Option<Instant>,
}

impl LeadWatcher {
    /// Called with the agent records on every watcher round; looks every [`EVERY`].
    pub fn tick(&mut self, cfg: &Arc<Config>, records: &[Agent]) {
        if self.last.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        for lead in store::list(&cfg.home).into_iter().filter(Lead::active) {
            if driver::has_work(&lead, &driver::observe(&cfg.home, &lead, records)) {
                kick(cfg, &lead.id);
            }
        }
    }
}

/// Every Lead, newest first.
pub fn list(cfg: &Config) -> Vec<Lead> {
    store::list(&cfg.home)
}

/// The last `n` lines of a Lead's journal.
pub fn journal(cfg: &Config, id: &str, n: usize) -> Vec<String> {
    store::journal_tail(&cfg.home, id, n)
}

/// Records a new Lead and starts its first shift.
pub fn create(cfg: &Arc<Config>, new: &NewLead) -> Result<String, String> {
    let id = driver::create(&cfg.home, new)?;
    kick(cfg, &id);
    Ok(id)
}

pub fn act(cfg: &Arc<Config>, id: &str, action: Action) -> Result<(), String> {
    driver::act(cfg, id, action)?;
    kick(cfg, id);
    Ok(())
}

/// The requests that wait for the user, as (Lead id, Lead title, request), for Waiting for You.
pub fn pending(leads: &[Lead]) -> Vec<(String, String, Approval)> {
    leads.iter().filter(|l| l.active()).flat_map(|l| l.pending().map(move |a| (l.id.clone(), l.title.clone(), a.clone()))).collect()
}

/// A one-line summary of a Lead for lists.
pub fn summary(lead: &Lead) -> String {
    let mut text = lead.state.label().to_string();
    if lead.pause == Some(PauseReason::Budget) {
        text.push_str(" (budget)");
    }
    if !lead.plan.items.is_empty() {
        text.push_str(&format!(" · {} items done", bca::lead::cli::progress(lead)));
    }
    let working = lead.workers.iter().filter(|w| w.active()).count();
    if working > 0 {
        text.push_str(&format!(" · {working} working"));
    }
    text
}
