//! Task sources in the app (`bca::tasksource`): starting an item as a task, delivering its text as the new
//! conversation's first message, and moving the item on when the task's branch is merged.

use crate::app::AppCore;
use crate::config::Config;
use crate::input::InputGates;
use crate::taskgoals::{DeliveryState, Way};
use crate::tasks::{Changed, TaskFile};
use bca::agent::{Agent, Kind};
use bca::status::Status;
use bca::tasksource::{self, Item, Source};
use bca::tmux::Tmux;
use std::path::Path;
use std::time::Duration;

/// A first message whose conversation never shows up is dropped after this long.
const GIVE_UP: Duration = Duration::from_secs(15 * 60);

/// What Start did: the task and conversation, and what happened to the item (empty when nothing was asked).
pub struct Started {
    pub changed: Changed,
    pub item_note: String,
}

impl AppCore {
    /// The open items of `source` for the project `project`. Blocking: starts its MCP server or runs `gh`.
    pub fn source_items(&self, source: &Source, project: &str) -> Result<Vec<Item>, String> {
        tasksource::items(&self.cfg.home, source, Path::new(project))
    }

    /// Starts item `id` of `source` as a new task in `project`: its own worktree and branch named after the item,
    /// one `kind` conversation (Claude Code or Codex) that gets the item's title and body as its first message, the
    /// link back recorded, and the item moved to its started status. Blocking.
    pub fn source_start(&self, source: &Source, id: &str, project: &str, kind: &str) -> Result<Started, String> {
        if !matches!(Kind::of_command(kind), Kind::Claude | Kind::Codex) {
            return Err("An item's text is delivered to Claude Code or Codex; pick one of those.".into());
        }
        let item = tasksource::item(&self.cfg.home, source, id, Path::new(project))?;
        let changed = self.task_new(project, &tasksource::task_name(&item), kind, None, None, true)?;
        let agent = changed.agent.clone().ok_or("The task started no conversation")?;
        let task = changed.file.current.clone();
        let branch = bca::agent::load(&agent)?
            .and_then(|r| bca::branch::info(Path::new(&r.cwd)))
            .map(|i| i.branch)
            .unwrap_or_default();
        let project = changed.file.tasks.iter().find(|t| Some(&t.id) == task.as_ref()).map_or(project.to_string(), |t| t.project.clone());
        let item_note = tasksource::begin(&self.cfg.home, source, &item, &project, &agent, task.as_deref(), &branch)?;
        Ok(Started { changed, item_note })
    }
}

/// After conversation `name`'s branch was merged: the items started in it, or in its task, move to done.
pub fn merged(cfg: &Config, file: &TaskFile, name: &str, said: &str) -> String {
    let task = file.tasks.iter().find(|t| t.agents.iter().any(|a| a == name)).map(|t| t.id.as_str());
    tasksource::merged(&cfg.home, name, task, said)
}

/// Hands each started item's text to its conversation once that can take it: through the queued-input inbox, or
/// typed into a fresh Codex's welcome prompt (as task goals are delivered).
#[derive(Default)]
pub struct PromptPump;

impl PromptPump {
    pub fn tick(&mut self, cfg: &Config, records: &[Agent], tmux: &Tmux, gates: &InputGates) -> Result<(), String> {
        let mut first_error = None;
        for (name, text, age) in tasksource::pending_prompts(&cfg.home) {
            let Some(agent) = records.iter().find(|r| r.name == name) else {
                if age > GIVE_UP {
                    tasksource::clear_prompt(&cfg.home, &name);
                }
                continue;
            };
            if agent.status == Status::Exited || !matches!(agent.kind, Kind::Claude | Kind::Codex) {
                tasksource::clear_prompt(&cfg.home, &name);
                continue;
            }
            let Some(way) = crate::taskgoals::way(agent, tmux) else { continue };
            if matches!(way, Way::Paste(_)) && age < Duration::from_secs(2) {
                // Codex's welcome screen draws in steps; give it a moment.
                continue;
            }
            match crate::taskgoals::deliver(cfg, agent, "source", &text, &way, tmux, gates) {
                Ok(DeliveryState::Queued | DeliveryState::Written | DeliveryState::Unknown) => tasksource::clear_prompt(&cfg.home, &name),
                Ok(DeliveryState::Unavailable) => {}
                Err(e) => {
                    first_error.get_or_insert(format!("first message to {name}: {e}"));
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_first_message_for_a_conversation_that_ended_or_cannot_take_it_is_dropped() {
        let home = std::env::temp_dir().join(format!("bca-sourcework-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let cfg = Config { home: home.clone(), socket: "sources-test".into(), bca_bin: "bca".into(), user_statusline: None };
        for name in ["gone-a", "pi-a", "late-a"] {
            tasksource::queue_prompt(&home, name, "Work on it").unwrap();
        }
        let agent = |name: &str, kind: &str, status: &str| -> Agent {
            serde_json::from_value(serde_json::json!({
                "name": name, "kind": kind, "command": kind, "cwd": "/w", "created_at": 1, "status": status, "status_since": 1,
                "window_id": null, "pane_id": null, "session_id": null, "last_message": null, "waiting_for": null,
                "model": null, "effort": null, "label": null
            }))
            .unwrap()
        };
        let records = [agent("gone-a", "claude", "exited"), agent("pi-a", "pi", "idle")];
        PromptPump.tick(&cfg, &records, &Tmux::from_env(), &InputGates::default()).unwrap();
        let left: Vec<String> = tasksource::pending_prompts(&home).into_iter().map(|(n, ..)| n).collect();
        assert_eq!(left, ["late-a"], "a conversation not listed yet may still be starting");
        let _ = std::fs::remove_dir_all(&home);
    }
}
