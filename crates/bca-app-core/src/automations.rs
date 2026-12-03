//! The automations scheduler (`bca::automation`) in the app's background: every few seconds it looks at the
//! conversations, the pull requests the branch watcher last read, the task sources (every five minutes), the
//! watched files and the webhook calls, lets the planner decide what is due, and starts those runs on worker
//! threads. It runs only while the app runs: a schedule missed while the app was closed runs once at the next start.
//!
//! Runs on a joined machine go through `fleet` (start there, then send the prompt once it is up).

use crate::app::AppCore;
use crate::config::Config;
use crate::events::{Event, EventBus};
use crate::gitflow::GitWatch;
use bca::automation::trigger::{AgentSeen, ItemSeen, Observed, PrSeen};
use bca::automation::{self, Action, Automation, Outcome, Run, Summary, When, schedule};
use bca::bot::{self, Bot};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the scheduler looks; a webhook call wakes it at once.
const TICK: Duration = Duration::from_secs(10);
/// How often a task source's open items are read (it starts an MCP server or runs `gh`).
const SOURCES_EVERY: Duration = Duration::from_secs(5 * 60);

/// Runs started by the app that have not been recorded yet, by automation.
#[derive(Default)]
pub struct Scheduler {
    starting: Mutex<HashMap<String, u32>>,
    /// The webhook tokens of the automations, for the endpoint.
    tokens: Arc<Mutex<BTreeSet<String>>>,
}

impl Scheduler {
    fn begin(&self, id: &str) {
        *self.starting.lock().unwrap_or_else(|e| e.into_inner()).entry(id.to_string()).or_default() += 1;
    }

    fn end(&self, id: &str) {
        let mut starting = self.starting.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = starting.get_mut(id) {
            *n = n.saturating_sub(1);
        }
    }

    fn starting(&self, id: &str) -> u32 {
        self.starting.lock().unwrap_or_else(|e| e.into_inner()).get(id).copied().unwrap_or(0)
    }
}

fn state_path(home: &Path) -> PathBuf {
    automation::dir(home).join("state.json")
}

fn load_state(home: &Path) -> BTreeMap<String, schedule::Memory> {
    std::fs::read_to_string(state_path(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_state(home: &Path, state: &BTreeMap<String, schedule::Memory>) {
    let text = serde_json::to_string_pretty(state).unwrap_or_default();
    let _ = std::fs::create_dir_all(automation::dir(home));
    if let Err(e) = crate::config::write_atomic(&state_path(home), &text) {
        eprintln!("bca-app: automations state not saved: {e}");
    }
}

/// Watches the paths of the file triggers (recursively for a folder) and stamps each one when something in it changes.
struct FileWatch {
    watcher: Option<notify::RecommendedWatcher>,
    paths: BTreeSet<String>,
    stamps: Arc<Mutex<BTreeMap<String, u64>>>,
}

impl FileWatch {
    fn new() -> Self {
        let stamps: Arc<Mutex<BTreeMap<String, u64>>> = Arc::default();
        let seen = stamps.clone();
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else { return };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            let mut stamps = seen.lock().unwrap_or_else(|e| e.into_inner());
            for root in stamps.keys().cloned().collect::<Vec<_>>() {
                if event.paths.iter().any(|p| p.starts_with(&root)) {
                    stamps.insert(root, now);
                }
            }
        })
        .map_err(|e| eprintln!("bca-app: file triggers cannot watch: {e}"))
        .ok();
        FileWatch { watcher, paths: BTreeSet::new(), stamps }
    }

    /// Watches exactly `wanted`.
    fn follow(&mut self, wanted: BTreeSet<String>) {
        use notify::Watcher;
        if wanted == self.paths {
            return;
        }
        let Some(watcher) = self.watcher.as_mut() else { return };
        for gone in self.paths.difference(&wanted) {
            let _ = watcher.unwatch(Path::new(gone));
            self.stamps.lock().unwrap_or_else(|e| e.into_inner()).remove(gone);
        }
        for new in wanted.difference(&self.paths) {
            self.stamps.lock().unwrap_or_else(|e| e.into_inner()).insert(new.clone(), 0);
            if let Err(e) = watcher.watch(Path::new(new), notify::RecursiveMode::Recursive) {
                eprintln!("bca-app: cannot watch {new}: {e}");
            }
        }
        self.paths = wanted;
    }

    fn stamps(&self) -> BTreeMap<String, u64> {
        self.stamps.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

type Items = BTreeMap<(String, String), Vec<ItemSeen>>;

/// The open items of each (source, project) the triggers name, read on a thread of their own.
#[derive(Default)]
struct SourcePoll {
    items: Arc<Mutex<Items>>,
    last: Option<Instant>,
    busy: Arc<std::sync::atomic::AtomicBool>,
}

impl SourcePoll {
    fn poll(&mut self, home: &Path, wanted: BTreeSet<(String, String)>) {
        use std::sync::atomic::Ordering;
        let due = self.last.is_none_or(|t| t.elapsed() >= SOURCES_EVERY);
        self.items.lock().unwrap_or_else(|e| e.into_inner()).retain(|k, _| wanted.contains(k));
        if wanted.is_empty() || !due || self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.last = Some(Instant::now());
        let (items, busy, home) = (self.items.clone(), self.busy.clone(), home.to_path_buf());
        std::thread::spawn(move || {
            for (name, project) in wanted {
                let found = bca::tasksource::find(&home, &name).and_then(|source| bca::tasksource::items(&home, &source, Path::new(&project)));
                match found {
                    Ok(list) => {
                        let seen = list.into_iter().map(|i| ItemSeen { id: i.id, title: i.title, body: i.body, link: i.link }).collect();
                        items.lock().unwrap_or_else(|e| e.into_inner()).insert((name, project), seen);
                    }
                    Err(e) => eprintln!("bca-app: task source {name} for automations: {e}"),
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
    }

    fn items(&self) -> Items {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// What the conversations and pull requests look like to the triggers.
fn observe(home: &Path, records: &[bca::agent::Agent], git: &GitWatch, tags: &mut HashMap<String, Option<String>>) -> (Vec<AgentSeen>, Vec<PrSeen>) {
    let agents = records
        .iter()
        .map(|a| AgentSeen {
            name: a.name.clone(),
            project: crate::tasks::project_of(&a.cwd),
            status: a.status,
            since: a.status_since,
            last_message: a.last_message.clone().unwrap_or_default(),
            automation: tags.entry(a.name.clone()).or_insert_with(|| bca::app_session::overrides(home, &a.name).and_then(|o| o.automation)).clone(),
        })
        .collect();
    let prs = git
        .last()
        .agents
        .iter()
        .filter_map(|(name, g)| {
            let pr = g.pr.as_ref()?;
            Some(PrSeen {
                agent: name.clone(),
                project: crate::tasks::project_of(&g.cwd),
                branch: g.info.branch.clone(),
                number: pr.number,
                url: pr.url.clone(),
                failing: pr.failing().map(|c| c.name.clone()).collect(),
                comments: pr
                    .comments
                    .iter()
                    .map(|c| {
                        let place = match (&c.path, c.line) {
                            (Some(p), Some(l)) => format!("{p}:{l}"),
                            (Some(p), None) => p.clone(),
                            _ => String::new(),
                        };
                        (c.id.clone(), c.author.clone(), place, c.body.clone())
                    })
                    .collect(),
            })
        })
        .collect();
    (agents, prs)
}

/// Starts `def` on a joined machine: a new conversation there (then the prompt once it is up), or the prompt sent to
/// a conversation there.
pub fn run_remote(home: &Path, def: &Automation, prompt: &str) -> Outcome {
    let machine = def.machine.clone().unwrap_or_default();
    let found = crate::remote::load(&home.join(crate::remote::MACS_FILE)).and_then(|macs| macs.into_iter().find(|m| m.name == machine).ok_or_else(|| format!("No joined machine named {machine}")));
    let result = found.and_then(|mac| {
        let remote = crate::fleet::remote_bin().ok_or("bca-remote is not installed")?;
        match &def.action {
            Action::New { project, agent, .. } => {
                let name = crate::fleet::start_on(home, &remote, &mac, project, agent)?;
                // The prompt goes in once the new conversation waits for input (up to two minutes).
                for _ in 0..24 {
                    std::thread::sleep(Duration::from_secs(5));
                    let up = crate::fleet::agents(home, &remote, &mac)?
                        .iter()
                        .any(|a| a["name"] == name.as_str() && matches!(a["status"].as_str(), Some("idle" | "needs_reply")));
                    if up {
                        crate::fleet::tell_on(home, &remote, &mac, &name, prompt)?;
                        return Ok(Outcome::Started { agent: format!("{name} on {machine}") });
                    }
                }
                Err(format!("{name} started on {machine} but was not ready for the prompt within two minutes"))
            }
            Action::Tell { conversation } => crate::fleet::tell_on(home, &remote, &mac, conversation, prompt).map(|_| Outcome::Sent { agent: format!("{conversation} on {machine}") }),
            Action::Command { .. } => Err("A bca command runs on this computer only".into()),
        }
    });
    result.unwrap_or_else(|error| Outcome::Failed { error })
}

/// Runs `def` for `event` on a worker thread and reports how it went.
fn start(cfg: Arc<Config>, scheduler: Arc<Scheduler>, bus: Arc<EventBus>, def: Automation, event: automation::Event, force: bool) {
    scheduler.begin(&def.id);
    std::thread::spawn(move || {
        let home = cfg.home.clone();
        let remote = move |def: &Automation, prompt: &str| run_remote(&home, def, prompt);
        let result = automation::run(&cfg, &def, &event, force, Some(&remote));
        scheduler.end(&def.id);
        match result {
            Ok(run) => report(&bus, &def, &run),
            Err(e) => eprintln!("bca-app: automation {} not run: {e}", def.id),
        }
        bus.emit(Event::Automations);
    });
}

/// A failed run, or one skipped for the cap, is told to the user.
fn report(bus: &Arc<EventBus>, def: &Automation, run: &Run) {
    let body = match &run.outcome {
        Outcome::Failed { error } => error.clone(),
        Outcome::Command { ok: false, .. } => run.outcome.summary(),
        Outcome::Skipped { reason } if reason.contains("cap") => format!("Skipped: {reason}"),
        _ => return,
    };
    let key = format!("automation:{}", def.id);
    if let Err(e) = crate::notify::send(key, format!("{} did not run", def.name), body, crate::notify::Handlers::bus(bus.clone())) {
        eprintln!("bca-app: {e}");
    }
}

/// The scheduler's thread. Started once by `AppCore::start`.
pub fn spawn(cfg: Arc<Config>, git: Arc<GitWatch>, scheduler: Arc<Scheduler>, bus: Arc<EventBus>) {
    let (calls_tx, calls) = channel::<(String, String)>();
    let tokens = scheduler.tokens.clone();
    match automation::webhook::bind(&cfg.home) {
        Ok(listener) => automation::webhook::serve(listener, move |t| tokens.lock().unwrap_or_else(|e| e.into_inner()).contains(t), calls_tx),
        Err(e) => eprintln!("bca-app: {e}"),
    }
    std::thread::spawn(move || tick_forever(&cfg, &git, &scheduler, &bus, &calls));
}

fn tick_forever(cfg: &Arc<Config>, git: &GitWatch, scheduler: &Arc<Scheduler>, bus: &Arc<EventBus>, calls: &Receiver<(String, String)>) {
    let home = cfg.home.clone();
    let mut memory = load_state(&home);
    let mut files = FileWatch::new();
    let mut sources = SourcePoll::default();
    let mut tags: HashMap<String, Option<String>> = HashMap::new();
    let mut webhooks = Vec::new();
    let mut saved = Instant::now();
    loop {
        let defs = match automation::definitions(&home) {
            Ok(defs) => defs,
            Err(e) => {
                eprintln!("bca-app: automations: {e}");
                Vec::new()
            }
        };
        *scheduler.tokens.lock().unwrap_or_else(|e| e.into_inner()) =
            defs.iter().filter(|d| d.enabled).flat_map(|d| d.when.iter()).filter_map(|w| match w { When::Webhook { token } => Some(token.clone()), _ => None }).collect();
        let whens = || defs.iter().filter(|d| d.enabled).flat_map(|d| d.when.iter());
        files.follow(whens().filter_map(|w| match w { When::FileChanged { path } => Some(path.clone()), _ => None }).collect());
        sources.poll(&home, whens().filter_map(|w| match w { When::SourceItem { source, project } if !project.is_empty() => Some((source.clone(), project.clone())), _ => None }).collect());

        let records = automation::live_records();
        let (agents, prs) = observe(&home, &records, git, &mut tags);
        tags.retain(|name, _| records.iter().any(|r| &r.name == name));
        let observed = Observed { agents: Some(agents), prs: Some(prs), items: sources.items(), files: files.stamps(), webhooks: std::mem::take(&mut webhooks) };
        let now = bca::agent::now_secs() as i64;
        let mut fired: BTreeMap<String, Vec<automation::Event>> = BTreeMap::new();
        for def in defs.iter().filter(|d| d.enabled) {
            let mem = memory.entry(def.id.clone()).or_default();
            for when in def.when.iter().filter(|w| !w.is_schedule()) {
                let events = automation::trigger::fire(&def.id, when, &observed, &mut mem.seen, now);
                fired.entry(def.id.clone()).or_default().extend(events);
            }
            let wanted: BTreeSet<String> = def.when.iter().map(When::to_string).collect();
            mem.seen.retain(|k, _| wanted.contains(k));
        }

        let runs = automation::runs(&home);
        let load = |id: &str| {
            let mut load = automation::current_load(&home, id, &runs, &records);
            load.active += scheduler.starting(id);
            load
        };
        let before = memory.clone();
        let quiet = fired.values().all(Vec::is_empty);
        let decisions = schedule::plan(&defs, &mut memory, fired, &load, now, &schedule::local);
        let mut changed = !decisions.is_empty();
        for decision in decisions {
            match decision {
                schedule::Decision::Run { id, event } => {
                    if let Some(def) = defs.iter().find(|d| d.id == id) {
                        start(cfg.clone(), scheduler.clone(), bus.clone(), def.clone(), event, false);
                    }
                }
                schedule::Decision::Skip { id, event, reason } => {
                    let run = Run { id: automation::run_id(now), automation: id.clone(), at: now, why: event.summary, machine: None, subject: None, outcome: Outcome::Skipped { reason } };
                    if let Err(e) = automation::record(&home, &run) {
                        eprintln!("bca-app: {e}");
                    }
                    if let Some(def) = defs.iter().find(|d| d.id == id) {
                        report(bus, def, &run);
                    }
                }
            }
        }
        for (id, force) in automation::take_requests(&home) {
            match automation::find(&home, &id) {
                Ok(def) => start(cfg.clone(), scheduler.clone(), bus.clone(), def, automation::Event::manual(now), force),
                Err(e) => eprintln!("bca-app: {e}"),
            }
            changed = true;
        }
        // Only the time looked up to changes on a quiet tick: that is saved once a minute. A tick that decided
        // anything is saved at once, so a restart never runs the same minute twice.
        if memory != before && (changed || !quiet || saved.elapsed() >= Duration::from_secs(60)) {
            save_state(&home, &memory);
            saved = Instant::now();
        }
        if changed {
            bus.emit(Event::Automations);
        }
        // A webhook call wakes the scheduler at once; calls coming together are taken together.
        match calls.recv_timeout(TICK) {
            Ok(call) => {
                webhooks.push(call);
                webhooks.extend(calls.try_iter());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
        }
    }
}

// ---- What the pages call ---------------------------------------------------------------------------------------

/// A custom bot with its automation's next run and last result.
#[derive(Clone, Debug)]
pub struct BotView {
    pub bot: Bot,
    pub summary: Summary,
}

impl AppCore {
    /// The automations (built-in ones first) with their next run and last result. Reads the run history.
    pub fn automations_list(&self) -> Result<Vec<Summary>, String> {
        let defs = automation::load(&self.cfg.home)?;
        Ok(automation::summaries(&self.cfg.home, defs, &automation::live_records(), bca::agent::now_secs() as i64))
    }

    pub fn automation_save(&self, def: Automation) -> Result<Automation, String> {
        let saved = automation::upsert(&self.cfg.home, def)?;
        self.bus.emit(Event::Automations);
        Ok(saved)
    }

    /// Deletes automation `id`, or custom bot `bot:<name>`. A built-in one stays deleted until restored.
    pub fn automation_remove(&self, id: &str) -> Result<(), String> {
        match id.strip_prefix("bot:") {
            Some(name) => bot::remove(&self.cfg.home, name)?,
            None => automation::remove(&self.cfg.home, id)?,
        }
        self.bus.emit(Event::Automations);
        Ok(())
    }

    /// Whether a built-in automation was deleted (so Restore Built-ins has something to do).
    pub fn automation_builtins_removed(&self) -> bool {
        automation::builtins_removed(&self.cfg.home).unwrap_or(false)
    }

    /// Brings back the deleted built-in automations.
    pub fn automation_restore_builtins(&self) -> Result<(), String> {
        automation::restore_builtins(&self.cfg.home)?;
        self.bus.emit(Event::Automations);
        Ok(())
    }

    pub fn automation_set_enabled(&self, id: &str, on: bool) -> Result<(), String> {
        match id.strip_prefix("bot:") {
            Some(name) => bot::update(&self.cfg.home, name, |b| b.paused = !on).map(|_| ())?,
            None => automation::update(&self.cfg.home, id, |a| a.enabled = on).map(|_| ())?,
        }
        self.bus.emit(Event::Automations);
        Ok(())
    }

    /// Runs automation (or `bot:<name>`) `id` now, as Run Now does. Blocking: starts a conversation or a command.
    pub fn automation_run_now(&self, id: &str) -> Result<Run, String> {
        let def = automation::find(&self.cfg.home, id)?;
        self.automations.begin(id);
        let home = self.cfg.home.clone();
        let remote = move |def: &Automation, prompt: &str| run_remote(&home, def, prompt);
        let result = automation::run(&self.cfg, &def, &automation::Event::manual(bca::agent::now_secs() as i64), false, Some(&remote));
        self.automations.end(id);
        self.bus.emit(Event::Automations);
        result
    }

    /// Its newest runs, newest first.
    pub fn automation_history(&self, id: &str, limit: usize) -> Vec<Run> {
        automation::history(&self.cfg.home, id, limit)
    }

    /// The URL of a webhook trigger, once the endpoint has its port.
    pub fn webhook_url(&self, token: &str) -> Option<String> {
        automation::webhook::url(&self.cfg.home, token)
    }

    /// The custom bots with their next run and last result.
    pub fn custom_bots(&self) -> Vec<BotView> {
        let bots = bot::load_all(&self.cfg.home);
        let defs = bots.iter().map(Bot::automation).collect();
        let summaries = automation::summaries(&self.cfg.home, defs, &automation::live_records(), bca::agent::now_secs() as i64);
        bots.into_iter().zip(summaries).map(|(bot, summary)| BotView { bot, summary }).collect()
    }

    /// Saves a custom bot; `old_name` is its name before an edit that renamed it.
    pub fn custom_bot_save(&self, new: &Bot, old_name: Option<&str>) -> Result<(), String> {
        bot::save(&self.cfg.home, new)?;
        if let Some(old) = old_name.filter(|o| *o != new.name) {
            bot::remove(&self.cfg.home, old)?;
        }
        self.bus.emit(Event::Automations);
        Ok(())
    }

    pub fn custom_bot_remove(&self, name: &str) -> Result<(), String> {
        bot::remove(&self.cfg.home, name)?;
        self.bus.emit(Event::Automations);
        Ok(())
    }

    /// The names of BC Agents' MCP servers, for a bot's tool picker.
    pub fn mcp_names(&self) -> Vec<String> {
        bca::mcp::load(&self.cfg.home).map(|f| f.servers.into_iter().map(|s| s.name).collect()).unwrap_or_default()
    }

    /// The joined machines' names, for an automation's Where.
    pub fn machine_names(&self) -> Vec<String> {
        self.remote_macs_load().map(|macs| macs.into_iter().map(|m| m.name).collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scheduler_counts_runs_it_is_still_starting() {
        let scheduler = Scheduler::default();
        scheduler.begin("a");
        scheduler.begin("a");
        scheduler.end("a");
        assert_eq!((scheduler.starting("a"), scheduler.starting("b")), (1, 0));
    }

    #[test]
    fn a_missing_machine_fails_the_run_with_its_name() {
        let home = std::env::temp_dir().join(format!("bca-automations-remote-{}", std::process::id()));
        let def = Automation { id: "x".into(), name: "x".into(), machine: Some("studio".into()), action: Action::Tell { conversation: "c".into() }, ..Automation::default() };
        assert_eq!(run_remote(&home, &def, "hi"), Outcome::Failed { error: "No joined machine named studio".into() });
    }
}
