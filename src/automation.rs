//! Automations: a prompt BC Agents sends on a schedule or when something happens, to a new conversation or an
//! existing one, or a `bca` command it runs.
//!
//! Definitions live in `<home>/automations.json`; custom bots (`bot`) are automations with a fixed identity, kept as
//! `<home>/bots/<name>.json`. Each run is a line of `<home>/automations/runs.jsonl`. The app's scheduler
//! (`bca-app-core`'s `automations`) decides when to run them ([`schedule::plan`], [`trigger::fire`]); it runs only
//! while the app runs, and a schedule missed while the app was closed runs once at its next start. `bca automation
//! run` starts one at once from a terminal.
//!
//! Daily Analysis is the first built-in automation ([`DAILY_ID`]): off until turned on, daily at 09:10, it asks the
//! Daily Analysis conversation for the previous day (or, with a reports folder, for the oldest missing report).

pub mod schedule;
pub mod trigger;
pub mod webhook;

use crate::agent::{self, Agent, Kind, Res};
use crate::app_session::{Config, Overrides, write_atomic};
use crate::launch::Permissions;
use crate::status::Status;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The built-in Daily Analysis automation.
pub const DAILY_ID: &str = "daily-analysis";

/// `bca` subcommands an automation (and a custom bot's instructions) may run. Nothing that starts a program of its
/// own choosing or drives the screen.
pub const ALLOWED_COMMANDS: [&str; 15] =
    ["status", "tell", "read", "inbox", "ask", "ls", "changes", "review", "git", "source", "mcp", "signs", "workspace", "automation", "bot"];

// ---- Definitions -----------------------------------------------------------------------------------------------

/// When an automation runs: a schedule or a trigger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    /// Every day at `HH:MM` (local time).
    Daily { at: String },
    /// Monday to Friday at `HH:MM`.
    Weekdays { at: String },
    /// Every N minutes, on the clock (every 60: on the hour).
    Every { minutes: u32 },
    /// A 5-field cron expression (`schedule::Cron`).
    Cron { expr: String },
    /// A new open item in a task source, for a project.
    SourceItem { source: String, #[serde(default)] project: String },
    /// A conversation's pull request has new failing checks (project empty: any).
    CiFailed { #[serde(default)] project: String },
    /// A conversation's pull request has a new review comment.
    PrReview { #[serde(default)] project: String },
    /// A conversation finished its turn or ended: that one by name, or any in the project, or any.
    Finished { #[serde(default)] conversation: String, #[serde(default)] project: String },
    /// A file or folder changed (its modification time).
    FileChanged { path: String },
    /// Its webhook URL was called (`webhook`).
    Webhook { token: String },
}

impl When {
    pub fn is_schedule(&self) -> bool {
        matches!(self, When::Daily { .. } | When::Weekdays { .. } | When::Every { .. } | When::Cron { .. })
    }

    /// Reads the written form (what `Display` writes): `daily 09:10`, `weekdays 08:30`, `every 30m`, `every 2h`,
    /// `cron 0 9 * * 1-5`, `on source NAME [PROJECT]`, `on ci-failed [PROJECT]`, `on pr-review [PROJECT]`,
    /// `on finished [CONVERSATION or PROJECT]`, `on file PATH`, `on webhook [TOKEN]` (a new token when left out).
    pub fn parse(text: &str) -> Result<When, String> {
        let text = text.trim();
        // `~/…` is the user's home, so a path can be written as the page shows it.
        let path = |arg: &str| match arg.strip_prefix("~/") {
            Some(rest) => crate::platform::home_dir().join(rest).to_string_lossy().into_owned(),
            None => arg.to_string(),
        };
        let (word, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(w, r)| (w, r.trim()));
        let time = |rest: &str| schedule::parse_hhmm(rest).map(|_| rest.to_string()).ok_or_else(|| format!("{rest:?} is not a time like 09:10"));
        Ok(match word {
            "daily" => When::Daily { at: time(rest)? },
            "weekdays" => When::Weekdays { at: time(rest)? },
            "every" => When::Every { minutes: parse_interval(rest)? },
            "cron" => {
                schedule::Cron::parse(rest)?;
                When::Cron { expr: rest.split_whitespace().collect::<Vec<_>>().join(" ") }
            }
            "on" => {
                let (what, arg) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(w, r)| (w, r.trim()));
                match what {
                    "source" => {
                        let (source, project) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(s, p)| (s, p.trim()));
                        if source.is_empty() {
                            return Err("on source needs the source's name".into());
                        }
                        When::SourceItem { source: source.into(), project: path(project) }
                    }
                    "ci-failed" => When::CiFailed { project: path(arg) },
                    "pr-review" => When::PrReview { project: path(arg) },
                    "finished" if arg.starts_with('/') || arg.starts_with("~/") => When::Finished { conversation: String::new(), project: path(arg) },
                    "finished" => When::Finished { conversation: arg.into(), project: String::new() },
                    "file" if !arg.is_empty() => When::FileChanged { path: path(arg) },
                    "webhook" if arg.is_empty() => When::Webhook { token: webhook::new_token()? },
                    "webhook" if webhook::token_of(&format!("GET /hook/{arg} HTTP/1.1")).is_some() => When::Webhook { token: arg.into() },
                    _ => return Err(format!("Unknown trigger {rest:?}: on source NAME, on ci-failed, on pr-review, on finished, on file PATH or on webhook")),
                }
            }
            _ => return Err(format!("{text:?}: write daily HH:MM, weekdays HH:MM, every 30m, every 2h, cron M H D MON WD, or on <trigger>")),
        })
    }

    /// For people: "Every day at 09:10", "When CI fails", ...
    pub fn describe(&self) -> String {
        let scope = |p: &str| if p.is_empty() { String::new() } else { format!(" in {}", short_path(p)) };
        match self {
            When::Daily { at } => format!("Every day at {at}"),
            When::Weekdays { at } => format!("Weekdays at {at}"),
            When::Every { minutes } if minutes % 60 == 0 => format!("Every {} h", minutes / 60),
            When::Every { minutes } => format!("Every {minutes} min"),
            When::Cron { expr } => format!("Cron {expr}"),
            When::SourceItem { source, project } => format!("When {source} has a new item{}", scope(project)),
            When::CiFailed { project } => format!("When CI fails{}", scope(project)),
            When::PrReview { project } => format!("When a pull request gets a review comment{}", scope(project)),
            When::Finished { conversation, project } if conversation.is_empty() => format!("When a conversation finishes{}", scope(project)),
            When::Finished { conversation, .. } => format!("When {conversation} finishes"),
            When::FileChanged { path } => format!("When {} changes", short_path(path)),
            When::Webhook { .. } => "When its webhook is called".into(),
        }
    }
}

impl std::fmt::Display for When {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let with = |head: &str, arg: &str| if arg.is_empty() { head.to_string() } else { format!("{head} {arg}") };
        let text = match self {
            When::Daily { at } => format!("daily {at}"),
            When::Weekdays { at } => format!("weekdays {at}"),
            When::Every { minutes } if minutes % 60 == 0 => format!("every {}h", minutes / 60),
            When::Every { minutes } => format!("every {minutes}m"),
            When::Cron { expr } => format!("cron {expr}"),
            When::SourceItem { source, project } => with(&format!("on source {source}"), project),
            When::CiFailed { project } => with("on ci-failed", project),
            When::PrReview { project } => with("on pr-review", project),
            When::Finished { conversation, project } => with("on finished", if conversation.is_empty() { project } else { conversation }),
            When::FileChanged { path } => format!("on file {path}"),
            When::Webhook { token } => format!("on webhook {token}"),
        };
        f.write_str(&text)
    }
}

/// `30m`, `2h`, `90` (minutes) as minutes.
fn parse_interval(text: &str) -> Result<u32, String> {
    let text = text.trim().to_ascii_lowercase();
    let (number, unit) = match text.strip_suffix('h') {
        Some(n) => (n, 60),
        None => (text.strip_suffix('m').unwrap_or(&text), 1),
    };
    number.trim().parse::<u32>().ok().map(|n| n * unit).filter(|m| (1..=10_080).contains(m)).ok_or_else(|| format!("{text:?}: write every 30m or every 2h (1 minute to 7 days)"))
}

/// `~/…` for a path in the user's home.
pub fn short_path(path: &str) -> String {
    let home = crate::platform::home_dir();
    match Path::new(path).strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.to_string(),
    }
}

/// What a run does. A new kind (starting a goal, say) is a variant here with its arm in [`execute`] and
/// `Action::describe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// A new conversation in `project` that gets the prompt as its first message (Claude Code or Codex).
    New {
        project: String,
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// Its own worktree and branch (in a Git project).
        #[serde(default)]
        worktree: bool,
    },
    /// The prompt goes to an existing conversation: its name, `role:daily`, `role:pm` or `bot:<name>` (that bot's
    /// latest run).
    Tell { conversation: String },
    /// Runs `bca <args>` (one of [`ALLOWED_COMMANDS`]); the prompt is not used.
    Command { args: Vec<String> },
}

impl Default for Action {
    fn default() -> Self {
        Action::Tell { conversation: String::new() }
    }
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::New { project, agent, worktree, .. } => {
                format!("New {agent} conversation in {}{}", short_path(project), if *worktree { " (own worktree)" } else { "" })
            }
            Action::Tell { conversation } => format!("Send to {}", conversation_label(conversation)),
            Action::Command { args } => format!("Run bca {}", args.join(" ")),
        }
    }
}

fn conversation_label(conversation: &str) -> String {
    match conversation {
        "role:daily" => "Daily Analysis".into(),
        "role:pm" => "Project Manager".into(),
        other => other.strip_prefix("bot:").map_or_else(|| other.to_string(), |b| format!("bot {b}")),
    }
}

/// The reports folder of the built-in Daily Analysis: a run asks for the oldest day since `first_day` whose
/// `YYYY-MM-DD.md` is missing or empty there, at most three times per day.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyReports {
    pub reports: String,
    pub first_day: String,
}

/// A custom bot's identity on the automation it runs as (`bot::Bot::automation`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotLaunch {
    pub name: String,
    /// Prepended to every run's prompt: the bot's standing instructions and the `bca` commands it may run.
    pub preamble: String,
    pub mcp: Vec<String>,
    pub memory_bank: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Automation {
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub when: Vec<When>,
    #[serde(default)]
    pub prompt: String,
    pub action: Action,
    /// A joined machine (by its name in Machines) to run on; none for this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The agent's permission flags; none follows the app's setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
    /// Runs going at once (a conversation it started still working counts).
    #[serde(default = "one")]
    pub max_running: u32,
    /// Runs started per day at most.
    #[serde(default = "default_cap")]
    pub daily_cap: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub builtin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<DailyReports>,
    /// Set on a custom bot's automation; never stored in automations.json.
    #[serde(skip)]
    pub bot: Option<BotLaunch>,
}

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

pub const DEFAULT_CAP: u32 = 24;

fn default_cap() -> u32 {
    DEFAULT_CAP
}

impl Default for Automation {
    fn default() -> Self {
        Automation {
            id: String::new(),
            name: String::new(),
            enabled: true,
            when: Vec::new(),
            prompt: String::new(),
            action: Action::default(),
            machine: None,
            permissions: None,
            max_running: 1,
            daily_cap: DEFAULT_CAP,
            builtin: false,
            daily: None,
            bot: None,
        }
    }
}

/// An id made of the name: lowercase letters, digits and dashes.
pub fn slug(name: &str) -> String {
    let words: Vec<String> = name.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    let slug: String = words.join("-").chars().take(48).collect();
    slug.trim_end_matches('-').to_string()
}

impl Automation {
    /// What must hold before it is saved.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.chars().count() > 60 || self.name.chars().any(char::is_control) {
            return Err("Name: 1-60 characters on one line".into());
        }
        if self.daily_cap == 0 || self.max_running == 0 {
            return Err("The daily cap and the runs at once are at least 1".into());
        }
        match &self.action {
            Action::New { project, agent, model, effort, .. } => {
                if !Path::new(project).is_dir() {
                    return Err(format!("The project {project} is not a folder"));
                }
                if self.machine.is_none() && !matches!(Kind::of_command(agent), Kind::Claude | Kind::Codex) {
                    return Err("A new conversation gets its prompt as its first message: pick Claude Code or Codex".into());
                }
                for (what, v) in [("model", model), ("effort", effort)] {
                    if v.as_deref().is_some_and(|v| v.is_empty() || !v.chars().all(|c| c.is_ascii_alphanumeric() || "._-/:[]".contains(c))) {
                        return Err(format!("The {what} is not an id"));
                    }
                }
            }
            Action::Tell { conversation } if conversation.trim().is_empty() => return Err("Say which conversation gets the prompt".into()),
            Action::Tell { .. } => {}
            Action::Command { args } => {
                allowed_command(args)?;
                if self.machine.is_some() {
                    return Err("A bca command runs on this computer only".into());
                }
            }
        }
        if !matches!(self.action, Action::Command { .. }) && self.prompt.trim().is_empty() && self.daily.is_none() {
            return Err("Write the prompt".into());
        }
        for when in &self.when {
            if let When::Cron { expr } = when {
                schedule::Cron::parse(expr)?;
            }
        }
        Ok(())
    }

    /// The next schedule minute after `now`; `None` without a schedule.
    pub fn next_run(&self, now: i64) -> Option<i64> {
        schedule::next_slot(&self.when, now, &schedule::local)
    }
}

/// Whether `args` is a `bca` command an automation may run.
pub fn allowed_command(args: &[String]) -> Result<(), String> {
    match args.first() {
        Some(cmd) if ALLOWED_COMMANDS.contains(&cmd.as_str()) => Ok(()),
        Some(cmd) => Err(format!("bca {cmd} cannot be run by an automation; allowed: {}", ALLOWED_COMMANDS.join(", "))),
        None => Err("Write the bca command to run, such as: status --json".into()),
    }
}

/// Splits a command line into words: spaces separate, single or double quotes keep spaces.
pub fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let (mut word, mut quote, mut any) = (String::new(), None, false);
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            (None, c) => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words
}

// ---- Storage ---------------------------------------------------------------------------------------------------

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    automations: Vec<Automation>,
    /// Built-in automations the user deleted; they are not made again until restored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_builtins: Vec<String>,
}

fn file_path(home: &Path) -> PathBuf {
    home.join("automations.json")
}

/// `<home>/automations/`: runs, the scheduler's memory, tags of the conversations started.
pub fn dir(home: &Path) -> PathBuf {
    home.join("automations")
}

/// Held while automations are changed or a run is decided and started, by the app and the CLI alike.
pub fn lock(home: &Path) -> Res<std::fs::File> {
    let dir = dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".lock")).map_err(|e| e.to_string())?;
    file.lock().map_err(|e| format!("Locking the automations failed: {e}"))?;
    Ok(file)
}

fn read_file(home: &Path) -> Res<File> {
    match std::fs::read_to_string(file_path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", file_path(home).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(format!("Could not read {}: {e}", file_path(home).display())),
    }
}

fn write_file(home: &Path, file: &File) -> Res<()> {
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    write_atomic(&file_path(home), &serde_json::to_string_pretty(file).map_err(|e| e.to_string())?)
}

/// The built-in Daily Analysis as it is first made: off, daily at 09:10, the reports folder of an existing launchd
/// job of `scripts/daily-analysis.py` taken over when there is one.
pub fn daily_builtin(launch_agents: &Path) -> Automation {
    Automation {
        id: DAILY_ID.into(),
        name: "Daily Analysis".into(),
        enabled: false,
        when: vec![When::Daily { at: "09:10".into() }],
        prompt: "Start analysis {yesterday}".into(),
        action: Action::Tell { conversation: "role:daily".into() },
        daily_cap: 4,
        builtin: true,
        daily: migrated_daily(launch_agents),
        ..Automation::default()
    }
}

/// The `--reports` and `--first-day` of a launchd job that runs `daily-analysis.py`, from its plist in
/// `launch_agents` (`~/Library/LaunchAgents`).
pub fn migrated_daily(launch_agents: &Path) -> Option<DailyReports> {
    let entries = std::fs::read_dir(launch_agents).ok()?;
    for entry in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        if !text.contains("daily-analysis.py") {
            continue;
        }
        let strings: Vec<String> = text
            .split("<string>")
            .skip(1)
            .filter_map(|s| s.split_once("</string>").map(|(v, _)| v.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")))
            .collect();
        let after = |flag: &str| strings.iter().position(|s| s == flag).and_then(|i| strings.get(i + 1)).cloned();
        if let (Some(reports), Some(first_day)) = (after("--reports"), after("--first-day")) {
            return Some(DailyReports { reports, first_day });
        }
    }
    None
}

fn launch_agents_dir() -> PathBuf {
    crate::platform::home_dir().join("Library/LaunchAgents")
}

/// The automations, the built-in ones first (made on first use).
pub fn load(home: &Path) -> Res<Vec<Automation>> {
    let mut file = read_file(home)?;
    if !file.automations.iter().any(|a| a.id == DAILY_ID) && !file.removed_builtins.iter().any(|id| id == DAILY_ID) {
        file.automations.insert(0, daily_builtin(&launch_agents_dir()));
        let _held = lock(home)?;
        let mut current = read_file(home)?;
        if !current.automations.iter().any(|a| a.id == DAILY_ID) && !current.removed_builtins.iter().any(|id| id == DAILY_ID) {
            current.automations.insert(0, file.automations[0].clone());
            write_file(home, &current)?;
        }
        file = current;
    }
    Ok(file.automations)
}

/// Every definition the scheduler runs: the automations and the custom bots'.
pub fn definitions(home: &Path) -> Res<Vec<Automation>> {
    let mut all = load(home)?;
    all.extend(crate::bot::load_all(home).into_iter().map(|b| b.automation()));
    Ok(all)
}

/// The automation or custom bot (`bot:<name>`) with this id.
pub fn find(home: &Path, id: &str) -> Res<Automation> {
    if let Some(name) = id.strip_prefix("bot:") {
        return crate::bot::find(home, name).map(|b| b.automation());
    }
    load(home)?.into_iter().find(|a| a.id == id).ok_or_else(|| format!("No automation {id} (bca automation list)"))
}

/// Saves `automation` (checked), replacing the one with its id. A new one without an id gets one made of its name.
pub fn upsert(home: &Path, mut automation: Automation) -> Res<Automation> {
    automation.name = automation.name.trim().to_string();
    if automation.id.is_empty() {
        automation.id = slug(&automation.name);
        if automation.id.is_empty() {
            automation.id = "automation".into();
        }
        let taken = load(home)?;
        let base = automation.id.clone();
        let mut n = 2;
        while taken.iter().any(|a| a.id == automation.id) {
            automation.id = format!("{base}-{n}");
            n += 1;
        }
    }
    automation.check()?;
    let _held = lock(home)?;
    let mut file = read_file(home)?;
    match file.automations.iter_mut().find(|a| a.id == automation.id) {
        Some(old) => {
            automation.builtin = old.builtin;
            *old = automation.clone();
        }
        None => file.automations.push(automation.clone()),
    }
    write_file(home, &file)?;
    Ok(automation)
}

/// Changes the automation `id` with `change` and saves it.
pub fn update(home: &Path, id: &str, change: impl FnOnce(&mut Automation)) -> Res<Automation> {
    let mut automation = load(home)?.into_iter().find(|a| a.id == id).ok_or_else(|| format!("No automation {id}"))?;
    change(&mut automation);
    upsert(home, automation)
}

pub fn remove(home: &Path, id: &str) -> Res<()> {
    let _held = lock(home)?;
    let mut file = read_file(home)?;
    let found = file.automations.iter().find(|a| a.id == id).ok_or_else(|| format!("No automation {id}"))?;
    if found.builtin && !file.removed_builtins.iter().any(|r| r == id) {
        file.removed_builtins.push(id.to_string());
    }
    file.automations.retain(|a| a.id != id);
    write_file(home, &file)
}

/// Whether any built-in automation was deleted.
pub fn builtins_removed(home: &Path) -> Res<bool> {
    Ok(!read_file(home)?.removed_builtins.is_empty())
}

/// Brings back the deleted built-in automations (off, as when first made).
pub fn restore_builtins(home: &Path) -> Res<()> {
    {
        let _held = lock(home)?;
        let mut file = read_file(home)?;
        file.removed_builtins.clear();
        write_file(home, &file)?;
    }
    load(home).map(|_| ())
}

// ---- Runs ------------------------------------------------------------------------------------------------------

/// What happened when an event came, for the people looking at the history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub key: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default)]
    pub at: i64,
}

impl Event {
    /// A run asked for by a person (Run Now, `bca automation run`).
    pub fn manual(now: i64) -> Event {
        Event { key: format!("manual:{now}"), summary: "Run by hand".into(), detail: String::new(), at: now }
    }

    fn is_trigger(&self) -> bool {
        !self.key.starts_with("schedule:") && !self.key.starts_with("manual:")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    /// A new conversation was started; its prompt waits until the app delivers it.
    Started { agent: String },
    /// The prompt was queued to an existing conversation.
    Sent { agent: String },
    Command { ok: bool, output: String },
    Skipped { reason: String },
    Failed { error: String },
}

impl Outcome {
    pub fn agent(&self) -> Option<&str> {
        match self {
            Outcome::Started { agent } | Outcome::Sent { agent } => Some(agent),
            _ => None,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Outcome::Started { agent } => format!("Started {agent}"),
            Outcome::Sent { agent } => format!("Sent to {agent}"),
            Outcome::Command { ok: true, .. } => "Command done".into(),
            Outcome::Command { ok: false, output } => format!("Command failed: {}", output.lines().last().unwrap_or_default()),
            Outcome::Skipped { reason } => format!("Skipped: {reason}"),
            Outcome::Failed { error } => format!("Failed: {error}"),
        }
    }

    /// Whether it counts against the daily cap.
    pub fn counts(&self) -> bool {
        !matches!(self, Outcome::Skipped { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub automation: String,
    pub at: i64,
    /// What it ran for (the event's summary).
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The day a Daily Analysis run asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub outcome: Outcome,
}

fn runs_path(home: &Path) -> PathBuf {
    dir(home).join("runs.jsonl")
}

/// The history is cut to its newest lines once it grows past this.
const RUNS_LIMIT: u64 = 1024 * 1024;
const RUNS_KEPT: usize = 2000;

/// Adds `run` to the history.
pub fn record(home: &Path, run: &Run) -> Res<()> {
    use std::io::Write;
    let path = runs_path(home);
    std::fs::create_dir_all(dir(home)).map_err(|e| e.to_string())?;
    let line = serde_json::to_string(run).map_err(|e| e.to_string())?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())?;
    if file.metadata().is_ok_and(|m| m.len() > RUNS_LIMIT) {
        let runs = runs(home);
        let kept: Vec<String> = runs[runs.len().saturating_sub(RUNS_KEPT)..].iter().filter_map(|r| serde_json::to_string(r).ok()).collect();
        write_atomic(&path, &(kept.join("\n") + "\n"))?;
    }
    Ok(())
}

/// Every run in the history, oldest first; unreadable lines are skipped.
pub fn runs(home: &Path) -> Vec<Run> {
    std::fs::read_to_string(runs_path(home)).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// The newest `limit` runs of automation `id`, newest first.
pub fn history(home: &Path, id: &str, limit: usize) -> Vec<Run> {
    runs(home).into_iter().rev().filter(|r| r.automation == id).take(limit).collect()
}

/// The conversations each live record is, with its status as tmux sees it now.
pub fn live_records() -> Vec<Agent> {
    let (mut records, _) = agent::list();
    let panes = crate::tmux::Tmux::from_env().panes();
    for record in &mut records {
        record.status = record.effective_status(&panes);
    }
    records
}

/// How many of `id`'s runs are going (a conversation it started that is starting, working, waiting for approval or
/// has not got its prompt yet) and how many started on `today` (`YYYY-MM-DD`, local).
pub fn load_of(id: &str, runs: &[Run], records: &[Agent], waiting_prompt: &dyn Fn(&str) -> bool, today: &str, civil: &dyn Fn(i64) -> schedule::Civil) -> schedule::Load {
    let mine: Vec<&Run> = runs.iter().rev().filter(|r| r.automation == id).take(200).collect();
    let today = mine.iter().filter(|r| r.outcome.counts() && civil(r.at).date() == today).count() as u32;
    let active = mine
        .iter()
        .filter_map(|r| r.outcome.agent())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|name| {
            waiting_prompt(name)
                || records.iter().any(|a| a.name == *name && matches!(a.status, Status::Starting | Status::Running | Status::NeedsApproval))
        })
        .count() as u32;
    schedule::Load { active, today }
}

fn commands_dir(home: &Path) -> PathBuf {
    dir(home).join("running")
}

fn command_marker(home: &Path, id: &str, run: &str) -> PathBuf {
    commands_dir(home).join(format!("{}.{run}", id.replace([':', '/'], "_")))
}

/// [`load_of`] for `id` now, with its `bca` commands still running counted too.
pub fn current_load(home: &Path, id: &str, runs: &[Run], records: &[Agent]) -> schedule::Load {
    let today = schedule::local(now_secs()).date();
    let pending: Vec<String> = crate::tasksource::pending_prompts(home).into_iter().map(|(name, _, _)| name).collect();
    let mut load = load_of(id, runs, records, &|a| pending.iter().any(|p| p == a), &today, &schedule::local);
    let prefix = format!("{}.", id.replace([':', '/'], "_"));
    load.active += std::fs::read_dir(commands_dir(home))
        .map(|entries| entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&prefix)).count() as u32)
        .unwrap_or(0);
    load
}

// ---- Running ---------------------------------------------------------------------------------------------------

/// `def`'s prompt for `event`: `{date}` (today), `{yesterday}` and `{event}` (what happened) filled in. A trigger's
/// event is added at the end when the prompt does not place it. A custom bot's standing instructions come first.
pub fn prompt_for(def: &Automation, event: &Event, today: &str, yesterday: &str) -> String {
    let what = if event.detail.is_empty() { event.summary.clone() } else { format!("{}\n\n{}", event.summary, event.detail) };
    let mut prompt = def.prompt.replace("{date}", today).replace("{yesterday}", yesterday);
    if prompt.contains("{event}") {
        prompt = prompt.replace("{event}", &what);
    } else if event.is_trigger() {
        prompt = format!("{}\n\nWhat happened: {what}", prompt.trim_end());
    }
    match def.bot.as_ref().map(|b| b.preamble.trim()).filter(|p| !p.is_empty()) {
        Some(preamble) => format!("{preamble}\n\n---\n\n{}", prompt.trim()),
        None => prompt.trim().to_string(),
    }
}

/// The Daily Analysis day to ask for and its prompt: the oldest day from `first_day` through `yesterday` whose report
/// is missing (`reported` says), skipping days already asked for three times; `None` when every report is in.
pub fn daily_pick(reports: &DailyReports, yesterday: i64, reported: &dyn Fn(&str) -> bool, asked: &dyn Fn(&str) -> usize) -> Res<Option<(String, String)>> {
    let first = schedule::parse_date(&reports.first_day).ok_or_else(|| format!("The first day {:?} is not YYYY-MM-DD", reports.first_day))?;
    let day = (first..=yesterday).map(schedule::format_date).find(|d| !reported(d) && asked(d) < 3);
    Ok(day.map(|day| {
        let path = Path::new(&reports.reports).join(format!("{day}.md"));
        let prompt = format!("Start analysis {day}. Follow the daily analysis brief in this folder for that day and save the report to {}. This is an automatic catch-up run: analyse only that date, and do not regenerate a report that is already complete.", path.display());
        (day, prompt)
    }))
}

/// The conversation `wanted` names among `records`: `role:daily`, `role:pm`, `bot:<name>` (the bot's newest run that
/// is still there) or a conversation's name or tab label.
pub fn resolve<'a>(home: &Path, wanted: &str, records: &'a [Agent], runs: &[Run]) -> Res<&'a Agent> {
    let wanted = wanted.trim();
    let in_dir = |folder: &str| {
        let dir = crate::platform::canonicalize(home.join(folder)).ok().map(|d| d.to_string_lossy().into_owned());
        let mut found: Vec<&Agent> = records.iter().filter(|a| Some(&a.cwd) == dir.as_ref()).collect();
        found.sort_by_key(|a| (a.status == Status::Exited, std::cmp::Reverse(a.created_at)));
        found.first().copied()
    };
    let found = match wanted {
        "role:daily" => in_dir("daily").ok_or("No Daily Analysis conversation is open: start it on the Bots page")?,
        "role:pm" => in_dir("pm").ok_or("No Project Manager conversation is open: start it on the Bots page")?,
        _ => match wanted.strip_prefix("bot:") {
            Some(bot) => runs
                .iter()
                .rev()
                .filter(|r| r.automation == format!("bot:{bot}"))
                .filter_map(|r| r.outcome.agent())
                .find_map(|name| records.iter().find(|a| a.name == name && a.status != Status::Exited))
                .ok_or_else(|| format!("Bot {bot} has no conversation open"))?,
            None => records
                .iter()
                .find(|a| a.name == wanted)
                .or_else(|| records.iter().find(|a| a.label.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(wanted))))
                .ok_or_else(|| format!("No conversation {wanted}"))?,
        },
    };
    Ok(found)
}

/// Starts `def` on this computer with `prompt`: a new conversation (its prompt is delivered by the app once it is
/// up), a message queued to an existing one, or a `bca` command.
pub fn execute(cfg: &Config, def: &Automation, prompt: &str, runs: &[Run]) -> Outcome {
    let outcome = match &def.action {
        Action::New { project, agent, model, effort, worktree } => {
            let overrides = Overrides {
                automation: Some(def.id.clone()),
                bot: def.bot.as_ref().map(|b| b.name.clone()),
                permissions: def.permissions,
                mcp: def.bot.as_ref().map(|b| b.mcp.clone()),
                memory_bank: def.bot.as_ref().and_then(|b| b.memory_bank.clone()),
            };
            let place = if *worktree { crate::branch::Place::Worktree { task: Some(def.name.clone()) } } else { crate::branch::Place::Here };
            crate::app_session::create_tagged_agent(cfg, agent, project, model.as_deref(), effort.as_deref(), &place, &overrides)
                .and_then(|name| crate::tasksource::queue_prompt(&cfg.home, &name, prompt).map(|()| Outcome::Started { agent: name }))
        }
        Action::Tell { conversation } => {
            let records = live_records();
            resolve(&cfg.home, conversation, &records, runs).and_then(|agent| {
                let free = matches!(agent.kind, Kind::Claude | Kind::Codex) && matches!(agent.status, Status::Running | Status::Idle | Status::NeedsReply);
                if !free {
                    return Err(format!("{} cannot take a message now ({})", agent.name, agent.status.label()));
                }
                let id = format!("automation-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
                crate::inbox::enqueue(&cfg.home, agent, &id, prompt, None, None).map(|_| Outcome::Sent { agent: agent.name.clone() })
            })
        }
        Action::Command { args } => allowed_command(args).and_then(|()| {
            let limits = crate::subprocess::Limits { timeout: std::time::Duration::from_secs(600), max_bytes: 64 * 1024, own_group: true };
            let mut cmd = crate::platform::command(&cfg.bca_bin);
            cmd.args(args).stdin(std::process::Stdio::null()).env("BCA_HOME", &cfg.home).env("BCA_SOCKET", &cfg.socket);
            let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| format!("bca did not run: {e}"))?;
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            let tail: String = text.trim().chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
            Ok(match out.status {
                Some(status) => Outcome::Command { ok: status.success(), output: tail },
                None => Outcome::Command { ok: false, output: format!("{tail}\nStopped after 10 minutes") },
            })
        }),
    };
    outcome.unwrap_or_else(|error| Outcome::Failed { error })
}

fn now_secs() -> i64 {
    agent::now_secs() as i64
}

/// A new run's id.
pub fn run_id(now: i64) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("r-{now}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Starts a run on a joined machine (the app's `automations::run_remote`).
pub type Remote<'a> = &'a dyn Fn(&Automation, &str) -> Outcome;

/// Runs `def` for `event` now, on this computer, and records the run; `remote` starts a run on a joined machine
/// (only the app can: without it such a run fails). Takes the automations lock for its decision and start, so the
/// app and the CLI never start the same automation twice past its limit. `force` ignores the runs going and the cap.
pub fn run(cfg: &Config, def: &Automation, event: &Event, force: bool, remote: Option<Remote>) -> Res<Run> {
    let held = lock(&cfg.home)?;
    let now = now_secs();
    let today_civil = schedule::local(now);
    let today = today_civil.date();
    let yesterday_days = schedule::days_from_civil(today_civil.year, today_civil.month, today_civil.day) - 1;
    let yesterday = schedule::format_date(yesterday_days);
    let history = runs(&cfg.home);
    let mut run = Run { id: run_id(now), automation: def.id.clone(), at: now, why: event.summary.clone(), machine: def.machine.clone(), subject: None, outcome: Outcome::Skipped { reason: String::new() } };
    let records = live_records();
    let load = current_load(&cfg.home, &def.id, &history, &records);
    let mut prompt = prompt_for(def, event, &today, &yesterday);
    run.outcome = if !force && load.active >= def.max_running.max(1) {
        Outcome::Skipped { reason: "the previous run is still going".into() }
    } else if !force && load.today >= def.daily_cap {
        Outcome::Skipped { reason: format!("today's cap of {} runs is reached", def.daily_cap) }
    } else {
        let picked = match &def.daily {
            Some(reports) => {
                let reported = |day: &str| std::fs::metadata(Path::new(&reports.reports).join(format!("{day}.md"))).is_ok_and(|m| m.len() > 0);
                let asked = |day: &str| history.iter().filter(|r| r.automation == def.id && r.subject.as_deref() == Some(day) && matches!(r.outcome, Outcome::Sent { .. })).count();
                daily_pick(reports, yesterday_days, &reported, &asked).map(|p| p.map(|(day, text)| (Some(day), text)))
            }
            None => Ok(Some((None, prompt.clone()))),
        };
        match picked {
            Err(error) => Outcome::Failed { error },
            Ok(None) => Outcome::Skipped { reason: "every report is in (or was asked for three times)".into() },
            Ok(Some((subject, text))) => {
                run.subject = subject;
                prompt = text;
                match (&def.machine, remote) {
                    (Some(_), Some(remote)) => remote(def, &prompt),
                    (Some(machine), None) => Outcome::Failed { error: format!("Runs on {machine} start from the BC Agents app") },
                    // A command may take minutes: the lock is let go meanwhile and a marker counts it as going.
                    (None, _) if matches!(def.action, Action::Command { .. }) => {
                        let marker = command_marker(&cfg.home, &def.id, &run.id);
                        std::fs::create_dir_all(commands_dir(&cfg.home)).map_err(|e| e.to_string())?;
                        std::fs::write(&marker, "").map_err(|e| e.to_string())?;
                        drop(held);
                        let outcome = execute(cfg, def, &prompt, &history);
                        let _ = std::fs::remove_file(&marker);
                        run.outcome = outcome;
                        record(&cfg.home, &run)?;
                        return Ok(run);
                    }
                    (None, _) => execute(cfg, def, &prompt, &history),
                }
            }
        }
    };
    record(&cfg.home, &run)?;
    drop(held);
    Ok(run)
}

/// Asks the app to run `id` (`bca automation run` of one that runs on a joined machine): it picks this up within
/// seconds while it runs.
pub fn request(home: &Path, id: &str, force: bool) -> Res<()> {
    let dir = dir(home).join("requests");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let body = serde_json::json!({ "automation": id, "force": force }).to_string();
    write_atomic(&dir.join(format!("{}.json", run_id(now_secs()))), &body)
}

/// The runs asked for by [`request`], taken off the queue: (automation id, force).
pub fn take_requests(home: &Path) -> Vec<(String, bool)> {
    let Ok(entries) = std::fs::read_dir(dir(home).join("requests")) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok();
            let _ = std::fs::remove_file(&p);
            let v: serde_json::Value = serde_json::from_str(&text?).ok()?;
            Some((v["automation"].as_str()?.to_string(), v["force"].as_bool().unwrap_or(false)))
        })
        .collect()
}

// ---- What the app shows ----------------------------------------------------------------------------------------

/// An automation with its next run and its last result, for the page and `bca automation list`.
#[derive(Clone, Debug)]
pub struct Summary {
    pub def: Automation,
    pub next: Option<i64>,
    pub last: Option<Run>,
    /// The last run's conversation as it is now: working, finished or ended.
    pub last_state: Option<Status>,
}

pub fn summaries(home: &Path, defs: Vec<Automation>, records: &[Agent], now: i64) -> Vec<Summary> {
    let mut last: BTreeMap<String, Run> = BTreeMap::new();
    for run in runs(home) {
        last.insert(run.automation.clone(), run);
    }
    defs.into_iter()
        .map(|def| {
            let last = last.remove(&def.id);
            let last_state = last.as_ref().and_then(|r| r.outcome.agent()).and_then(|name| records.iter().find(|a| a.name == name)).map(|a| a.status);
            let next = def.enabled.then(|| def.next_run(now)).flatten();
            Summary { def, next, last, last_state }
        })
        .collect()
}

/// `t` as local `YYYY-MM-DD HH:MM`.
pub fn format_time(t: i64) -> String {
    let c = schedule::local(t);
    format!("{} {:02}:{:02}", c.date(), c.hour, c.minute)
}

/// One line for a run's result, with what its conversation is doing now.
pub fn result_line(run: &Run, state: Option<Status>) -> String {
    let state = match (run.outcome.agent(), state) {
        (Some(_), Some(Status::Running | Status::Starting)) => " (working)",
        (Some(_), Some(Status::NeedsApproval)) => " (needs approval)",
        (Some(_), Some(Status::NeedsReply | Status::Idle)) => " (finished)",
        (Some(_), Some(Status::Exited)) => " (ended)",
        (Some(_), None) => " (closed)",
        _ => "",
    };
    format!("{} {}{state}", format_time(run.at), run.outcome.summary())
}

mod cli;
pub use cli::{BOT_USAGE, USAGE, run_bot_cli, run_cli};

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("bca-automation-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn whens_read_and_write_the_same_text() {
        for text in ["daily 09:10", "weekdays 08:30", "every 30m", "every 2h", "cron 0 9 * * 1-5", "on source work /p/app", "on source work", "on ci-failed", "on pr-review /p", "on finished claude-3", "on finished /p/app", "on file /tmp/x y", "on webhook abc123"] {
            assert_eq!(When::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(When::parse("every 90").unwrap(), When::Every { minutes: 90 });
        assert!(matches!(When::parse("on webhook").unwrap(), When::Webhook { token } if token.len() == 32));
        for bad in ["daily 9", "every 0m", "cron * * *", "on rain", "hourly", "on file", "on webhook a/b"] {
            assert!(When::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(When::parse("every 2h").unwrap().describe(), "Every 2 h");
        assert_eq!(When::parse("on finished claude-3").unwrap().describe(), "When claude-3 finishes");
    }

    #[test]
    fn prompts_fill_in_dates_and_what_happened() {
        let def = Automation { prompt: "Review {yesterday}".into(), ..Automation::default() };
        let manual = Event::manual(5);
        assert_eq!(prompt_for(&def, &manual, "2026-12-03", "2026-12-02"), "Review 2026-12-02");
        let item = Event { key: "item:t1".into(), summary: "New item t1".into(), detail: "Fix login".into(), at: 1 };
        assert_eq!(prompt_for(&def, &item, "d", "y"), "Review y\n\nWhat happened: New item t1\n\nFix login");
        let placed = Automation { prompt: "Look at this: {event}. Today is {date}.".into(), ..Automation::default() };
        assert_eq!(prompt_for(&placed, &item, "d", "y"), "Look at this: New item t1\n\nFix login. Today is d.");
        let bot = Automation { bot: Some(BotLaunch { preamble: "You are Triage.".into(), ..BotLaunch::default() }), ..def };
        assert_eq!(prompt_for(&bot, &manual, "d", "y"), "You are Triage.\n\n---\n\nReview y");
    }

    #[test]
    fn daily_analysis_asks_for_the_oldest_missing_report_three_times_at_most() {
        let reports = DailyReports { reports: "/r".into(), first_day: "2026-11-28".into() };
        let yesterday = schedule::parse_date("2026-12-02").unwrap();
        let done = ["2026-11-28", "2026-11-30"];
        let reported = |d: &str| done.contains(&d);
        let (day, prompt) = daily_pick(&reports, yesterday, &reported, &|_| 0).unwrap().unwrap();
        assert_eq!(day, "2026-11-29");
        assert!(prompt.starts_with("Start analysis 2026-11-29.") && prompt.contains("/r/2026-11-29.md"));
        let asked = |d: &str| if d == "2026-11-29" { 3 } else { 0 };
        assert_eq!(daily_pick(&reports, yesterday, &reported, &asked).unwrap().unwrap().0, "2026-12-01");
        assert_eq!(daily_pick(&reports, yesterday, &|_| true, &|_| 0).unwrap(), None);
        let bad = DailyReports { first_day: "yesterday".into(), ..reports };
        assert!(daily_pick(&bad, yesterday, &reported, &|_| 0).is_err());
    }

    #[test]
    fn the_built_in_daily_analysis_takes_over_a_launchd_jobs_reports_folder() {
        let home = temp_home("daily");
        let agents = home.join("LaunchAgents");
        std::fs::create_dir_all(&agents).unwrap();
        assert_eq!(daily_builtin(&agents).daily, None);
        std::fs::write(agents.join("other.plist"), "<string>--reports</string><string>/nope</string>").unwrap();
        std::fs::write(
            agents.join("com.me.daily.plist"),
            "<array><string>/usr/bin/python3</string><string>/x/daily-analysis.py</string><string>--reports</string><string>/Users/me/R &amp; D</string><string>--first-day</string><string>2026-11-14</string></array>",
        )
        .unwrap();
        let daily = daily_builtin(&agents);
        assert_eq!(daily.daily, Some(DailyReports { reports: "/Users/me/R & D".into(), first_day: "2026-11-14".into() }));
        assert!(!daily.enabled && daily.builtin);
        assert_eq!(daily.when, vec![When::Daily { at: "09:10".into() }]);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn automations_are_saved_checked_and_built_ins_stay_removed_until_restored() {
        let home = temp_home("store");
        let listed = load(&home).unwrap();
        assert_eq!(listed[0].id, DAILY_ID);
        assert!(!builtins_removed(&home).unwrap());
        remove(&home, DAILY_ID).unwrap();
        assert!(load(&home).unwrap().iter().all(|a| a.id != DAILY_ID));
        assert!(builtins_removed(&home).unwrap());
        restore_builtins(&home).unwrap();
        assert_eq!(load(&home).unwrap()[0].id, DAILY_ID);
        assert!(!builtins_removed(&home).unwrap());
        let project = home.to_string_lossy().into_owned();
        let new = |name: &str| Automation {
            name: name.into(),
            prompt: "Triage".into(),
            when: vec![When::Daily { at: "08:00".into() }],
            action: Action::New { project: project.clone(), agent: "claude".into(), model: None, effort: None, worktree: false },
            ..Automation::default()
        };
        let saved = upsert(&home, new("Morning triage!")).unwrap();
        assert_eq!(saved.id, "morning-triage");
        assert_eq!(upsert(&home, new("Morning triage")).unwrap().id, "morning-triage-2");
        let mut shell = new("Shell");
        shell.action = Action::New { project: project.clone(), agent: "sh".into(), model: None, effort: None, worktree: false };
        assert!(upsert(&home, shell).unwrap_err().contains("Claude Code or Codex"));
        let mut command = new("Status");
        command.action = Action::Command { args: vec!["computer".into(), "click".into()] };
        assert!(upsert(&home, command).unwrap_err().contains("cannot be run"));
        update(&home, "morning-triage", |a| a.enabled = false).unwrap();
        assert!(!find(&home, "morning-triage").unwrap().enabled);
        remove(&home, "morning-triage").unwrap();
        assert!(find(&home, "morning-triage").is_err());
        assert_eq!(split_words("status --json 'a b' \"\""), ["status", "--json", "a b", ""]);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn the_load_counts_todays_runs_and_the_conversations_still_working() {
        let run = |at: i64, outcome: Outcome| Run { id: "r".into(), automation: "a".into(), at, why: String::new(), machine: None, subject: None, outcome };
        let day = schedule::days_from_civil(2026, 12, 3) * 86_400;
        let runs = [
            run(day - 3600, Outcome::Started { agent: "claude-1".into() }),
            run(day + 60, Outcome::Started { agent: "claude-2".into() }),
            run(day + 120, Outcome::Skipped { reason: "busy".into() }),
            run(day + 180, Outcome::Started { agent: "claude-3".into() }),
        ];
        let agent = |name: &str, status: Status| {
            let mut a: Agent = serde_json::from_value(serde_json::json!({"name": name, "kind": "claude", "command": "claude", "cwd": "/w", "created_at": 1, "status": "idle", "status_since": 1, "window_id": null, "pane_id": null, "session_id": null, "last_message": null, "model": null, "effort": null, "label": null})).unwrap();
            a.status = status;
            a
        };
        let records = [agent("claude-1", Status::Running), agent("claude-2", Status::NeedsReply), agent("claude-3", Status::Idle)];
        let load = load_of("a", &runs, &records, &|name| name == "claude-3", "2026-12-03", &schedule::utc);
        assert_eq!(load, schedule::Load { active: 2, today: 2 });
    }
}
