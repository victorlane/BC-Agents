//! What the sidebar shows, built from the app's records: projects (folders with tasks) and their conversations.
//! Temporary adapter: reads `tasks.json` and the agent records itself until `bca-app-core` provides the project
//! model (starred, frequent, recent).

use bca::agent::{self, Agent};
use bca::status::Status;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Deserialize, Default)]
struct TaskFile {
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    project_order: Vec<String>,
}

#[derive(Deserialize, Clone)]
struct Task {
    #[allow(dead_code)]
    id: String,
    project: String,
    name: String,
    #[serde(default)]
    created_at: u64,
    #[serde(default)]
    agents: Vec<String>,
}

/// One conversation row.
#[derive(Clone, Debug)]
pub struct Conversation {
    pub agent: String,
    pub title: String,
    pub kind: String,
    pub status: Status,
}

/// One project in the sidebar.
#[derive(Clone, Debug)]
pub struct Project {
    pub path: String,
    pub name: String,
    pub parent: String,
    pub conversations: Vec<Conversation>,
    pub last_used: u64,
}

impl Project {
    pub fn waiting(&self) -> usize {
        self.conversations.iter().filter(|c| matches!(c.status, Status::NeedsApproval | Status::NeedsReply)).count()
    }
}

/// The top-level folder: `SAN` for `C:\Users\v\Projects\SAN` or `/Users/v/Projects/SAN`.
pub fn project_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

/// The folder holding the project, with the home folder shortened to `~`.
pub fn project_parent(path: &str, home: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let parent = trimmed.rfind(['/', '\\']).map(|i| &trimmed[..i]).unwrap_or("");
    match parent.strip_prefix(home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => parent.to_string(),
    }
}

/// Projects in the dragged order, then most recently used first.
pub fn load(app_home: &Path) -> Vec<Project> {
    let file: TaskFile = std::fs::read_to_string(app_home.join("tasks.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let agents: BTreeMap<String, Agent> = agent::list().0.into_iter().map(|a| (a.name.clone(), a)).collect();
    let home = bca::platform::home_dir().to_string_lossy().into_owned();
    let mut by_path: BTreeMap<String, Vec<Task>> = BTreeMap::new();
    for t in file.tasks {
        by_path.entry(t.project.clone()).or_default().push(t);
    }
    let mut projects: Vec<Project> = by_path
        .into_iter()
        .map(|(path, tasks)| {
            let last_used = tasks.iter().map(|t| t.created_at).max().unwrap_or(0);
            let conversations = tasks
                .iter()
                .flat_map(|t| t.agents.iter().map(move |a| (t, a)))
                .filter_map(|(t, a)| {
                    let rec = agents.get(a)?;
                    let title = rec.label.clone().unwrap_or_else(|| if t.name.is_empty() { a.clone() } else { t.name.clone() });
                    Some(Conversation { agent: a.clone(), title, kind: kind_label(rec), status: rec.status })
                })
                .collect();
            Project { name: project_name(&path), parent: project_parent(&path, &home), path, conversations, last_used }
        })
        .collect();
    let rank = |p: &Project| file.project_order.iter().position(|o| o == &p.path).unwrap_or(usize::MAX);
    projects.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b.last_used.cmp(&a.last_used)));
    projects
}

fn kind_label(a: &Agent) -> String {
    let k = format!("{:?}", a.kind);
    match k.as_str() {
        "Claude" => "Claude".into(),
        "Codex" => "Codex".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_parents_on_both_platforms() {
        assert_eq!(project_name(r"C:\Users\v\Projects\SAN"), "SAN");
        assert_eq!(project_name("/Users/v/Projects/SAN/"), "SAN");
        assert_eq!(project_parent(r"C:\Users\v\Projects\SAN", r"C:\Users\v"), r"~\Projects");
        assert_eq!(project_parent("/Users/v/Projects/SAN", "/Users/v"), "~/Projects");
    }
}
