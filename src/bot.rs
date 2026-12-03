//! Custom bots: a named, reusable agent setup for a recurring job. Each is an automation with a fixed identity:
//! its project, agent and model, standing instructions put before every run's prompt, its schedule and triggers,
//! exactly which of BC Agents' MCP servers it gets, optionally a memory bank of its own (`bot-<name>`), its
//! permission flags, and the `bca` commands its instructions allow.
//!
//! A bot is one file, `<home>/bots/<name>.json`, so a plugin can ship one. (The folders beside them in `<home>/bots/`
//! are the companion bots' of the Bots page.) Its runs are the automation `bot:<name>`'s: each starts a new
//! conversation tagged with the bot (`app_session::Overrides`).

use crate::agent::Res;
use crate::automation::{self, Action, Automation, BotLaunch, When};
use crate::launch::Permissions;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bot {
    pub name: String,
    pub project: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Put before every run's prompt.
    #[serde(default)]
    pub instructions: String,
    /// What each run is asked to do (after the instructions).
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub when: Vec<When>,
    /// Its own worktree and branch per run.
    #[serde(default)]
    pub worktree: bool,
    /// Exactly these of BC Agents' MCP servers (`bca mcp list`).
    #[serde(default)]
    pub mcp: Vec<String>,
    /// A memory bank of its own instead of the project's.
    #[serde(default)]
    pub own_memory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
    /// The `bca` subcommands its instructions allow (best effort: told, not enforced).
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default = "one")]
    pub max_running: u32,
    #[serde(default = "cap")]
    pub daily_cap: u32,
}

fn one() -> u32 {
    1
}

fn cap() -> u32 {
    automation::DEFAULT_CAP
}

impl Default for Bot {
    fn default() -> Self {
        Bot {
            name: String::new(),
            project: String::new(),
            agent: "claude".into(),
            model: None,
            effort: None,
            instructions: String::new(),
            prompt: String::new(),
            when: Vec::new(),
            worktree: false,
            mcp: Vec::new(),
            own_memory: false,
            permissions: None,
            commands: Vec::new(),
            paused: false,
            max_running: 1,
            daily_cap: automation::DEFAULT_CAP,
        }
    }
}

/// A bot's name is its file name: lowercase letters, digits and dashes, 1-40 of them.
pub fn check_name(name: &str) -> Res<()> {
    let ok = !name.is_empty() && name.len() <= 40 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !name.starts_with('-');
    if ok { Ok(()) } else { Err(format!("{name:?}: a bot's name is 1-40 lowercase letters, digits and dashes")) }
}

/// Its memory bank: `bot-<name>`.
pub fn bank(name: &str) -> String {
    format!("bot-{name}")
}

impl Bot {
    /// The automation it runs as (`bot:<name>`).
    pub fn automation(&self) -> Automation {
        let mut preamble = format!("You are the bot \"{}\" in BC Agents.", self.name);
        if !self.instructions.trim().is_empty() {
            preamble = format!("{preamble}\n\n{}", self.instructions.trim());
        }
        if !self.commands.is_empty() {
            let bca = crate::app_session::cli_config().bca_bin;
            let list: Vec<String> = self.commands.iter().map(|c| format!("`{} {c}`", crate::launch::sh_word(&bca))).collect();
            preamble = format!("{preamble}\n\nOf BC Agents' commands you may run only: {}. Do not run other bca commands.", list.join(", "));
        }
        Automation {
            id: format!("bot:{}", self.name),
            name: self.name.clone(),
            enabled: !self.paused,
            when: self.when.clone(),
            prompt: self.prompt.clone(),
            action: Action::New { project: self.project.clone(), agent: self.agent.clone(), model: self.model.clone(), effort: self.effort.clone(), worktree: self.worktree },
            machine: None,
            permissions: self.permissions,
            max_running: self.max_running,
            daily_cap: self.daily_cap,
            builtin: false,
            daily: None,
            bot: Some(BotLaunch { name: self.name.clone(), preamble, mcp: self.mcp.clone(), memory_bank: self.own_memory.then(|| bank(&self.name)) }),
        }
    }

    pub fn check(&self, home: &Path) -> Res<()> {
        check_name(&self.name)?;
        if self.prompt.trim().is_empty() && self.instructions.trim().is_empty() {
            return Err("Write its instructions or what each run does".into());
        }
        for command in &self.commands {
            automation::allowed_command(std::slice::from_ref(command))?;
        }
        let known = crate::mcp::load(home).map(|f| f.servers.into_iter().map(|s| s.name).collect::<Vec<_>>()).unwrap_or_default();
        if let Some(missing) = self.mcp.iter().find(|m| !known.contains(m)) {
            return Err(format!("{missing} is not one of BC Agents' MCP servers (bca mcp list)"));
        }
        self.automation().check()
    }
}

fn path(home: &Path, name: &str) -> PathBuf {
    home.join("bots").join(format!("{name}.json"))
}

/// Every custom bot, by name; an unreadable file is reported on stderr and left out.
pub fn load_all(home: &Path) -> Vec<Bot> {
    let Ok(entries) = std::fs::read_dir(home.join("bots")) else { return Vec::new() };
    let mut bots: Vec<Bot> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json") && e.path().is_file())
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            match serde_json::from_str::<Bot>(&text) {
                Ok(bot) if check_name(&bot.name).is_ok() && e.path() == path(home, &bot.name) => Some(bot),
                Ok(_) => {
                    eprintln!("bca: {} is left out: its name does not match its file", e.path().display());
                    None
                }
                Err(err) => {
                    eprintln!("bca: {} is left out: {err}", e.path().display());
                    None
                }
            }
        })
        .collect();
    bots.sort_by(|a, b| a.name.cmp(&b.name));
    bots
}

pub fn find(home: &Path, name: &str) -> Res<Bot> {
    check_name(name)?;
    let text = std::fs::read_to_string(path(home, name)).map_err(|_| format!("No bot {name} (bca bot list)"))?;
    serde_json::from_str(&text).map_err(|e| format!("Bot {name} cannot be read: {e}"))
}

/// Saves `bot` (checked) as `<home>/bots/<name>.json`.
pub fn save(home: &Path, bot: &Bot) -> Res<()> {
    bot.check(home)?;
    let file = path(home, &bot.name);
    std::fs::create_dir_all(file.parent().unwrap_or(home)).map_err(|e| e.to_string())?;
    let _held = automation::lock(home)?;
    crate::app_session::write_atomic(&file, &serde_json::to_string_pretty(bot).map_err(|e| e.to_string())?)
}

pub fn remove(home: &Path, name: &str) -> Res<()> {
    check_name(name)?;
    let _held = automation::lock(home)?;
    std::fs::remove_file(path(home, name)).map_err(|_| format!("No bot {name}"))
}

/// Changes bot `name` with `change` and saves it.
pub fn update(home: &Path, name: &str, change: impl FnOnce(&mut Bot)) -> Res<Bot> {
    let mut bot = find(home, name)?;
    change(&mut bot);
    save(home, &bot)?;
    Ok(bot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_is_a_file_and_runs_as_an_automation_with_its_identity() {
        let home = std::env::temp_dir().join(format!("bca-bot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("bots/tabby")).unwrap();
        let project = home.to_string_lossy().into_owned();
        crate::mcp::upsert(&home, crate::mcp::Managed { name: "tracker".into(), transport: crate::mcp::Transport::Http { url: "https://t.example/mcp".into(), headers: Default::default() }, all_projects: false, projects: Vec::new(), off_in: Vec::new() }).unwrap();
        let bot = Bot {
            name: "triage".into(),
            project: project.clone(),
            instructions: "Sort new issues.".into(),
            prompt: "Go through today's issues.".into(),
            when: vec![When::Weekdays { at: "08:30".into() }],
            mcp: vec!["tracker".into()],
            own_memory: true,
            commands: vec!["status".into()],
            ..Bot::default()
        };
        save(&home, &bot).unwrap();
        assert!(home.join("bots/triage.json").is_file());
        assert_eq!(load_all(&home), [bot.clone()], "the companion bots' folders are not custom bots");
        let auto = bot.automation();
        assert_eq!(auto.id, "bot:triage");
        let launch = auto.bot.as_ref().unwrap();
        assert_eq!((launch.mcp.clone(), launch.memory_bank.clone()), (vec!["tracker".to_string()], Some("bot-triage".to_string())));
        assert!(launch.preamble.contains("Sort new issues.") && launch.preamble.contains("status`"));
        assert_eq!(automation::find(&home, "bot:triage").unwrap().name, "triage");
        assert!(automation::definitions(&home).unwrap().iter().any(|a| a.id == "bot:triage"));
        update(&home, "triage", |b| b.paused = true).unwrap();
        assert!(!find(&home, "triage").unwrap().automation().enabled);
        for bad in [Bot { name: "Bad Name".into(), ..bot.clone() }, Bot { mcp: vec!["nope".into()], ..bot.clone() }, Bot { commands: vec!["computer".into()], ..bot.clone() }] {
            assert!(save(&home, &bad).is_err());
        }
        remove(&home, "triage").unwrap();
        assert!(load_all(&home).is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }
}
