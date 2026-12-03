//! What the sidebar shows, built from `bca-app-core`: projects in Starred / Frequent / Recent / All Projects, each with
//! its conversations and their live status.

use bca::status::Status;
use bca_app_core::AppCore;
use bca_app_core::agents::AgentView;
use std::collections::HashMap;

/// One conversation row.
#[derive(Clone, Debug)]
pub struct Conversation {
    pub agent: String,
    pub title: String,
    /// Shown beside it ("Claude").
    pub kind: String,
    /// The agent id ("claude"), for its logo.
    pub kind_id: String,
    pub status: Status,
    /// The id of its task.
    pub task: String,
    /// Its task sends pull request feedback to it without a click.
    pub auto_feedback: bool,
    /// Its task is suspended: shown greyed, with Resume Task.
    pub suspended: bool,
    /// It runs isolated in a Docker container (`bca::sandbox`).
    pub isolated: bool,
}

/// The conversation a click on its project opens: the one in front if it is working there, else the first working
/// one, else one waiting for an approval, then for a reply, else the first that has not exited.
pub fn working_conversation<'a>(conversations: &'a [Conversation], active: Option<&str>) -> Option<&'a Conversation> {
    if let Some(front) = conversations.iter().find(|c| Some(c.agent.as_str()) == active && c.status == Status::Running) {
        return Some(front);
    }
    let rank = |s: Status| match s {
        Status::Running => 0,
        Status::NeedsApproval => 1,
        Status::NeedsReply => 2,
        Status::Starting | Status::Idle => 3,
        Status::Exited => 4,
    };
    conversations.iter().filter(|c| c.status != Status::Exited).min_by_key(|c| rank(c.status))
}

/// One project row.
#[derive(Clone, Debug)]
pub struct Project {
    pub path: String,
    pub name: String,
    pub parent: String,
    pub starred: bool,
    pub conversations: Vec<Conversation>,
}

impl Project {
    pub fn waiting(&self) -> usize {
        self.conversations.iter().filter(|c| matches!(c.status, Status::NeedsApproval | Status::NeedsReply)).count()
    }
}

#[derive(Clone, Debug)]
pub struct Section {
    pub label: &'static str,
    pub projects: Vec<Project>,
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

fn kind_label(kind: &str) -> String {
    match kind {
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        "codebuddy" => "CodeBuddy".into(),
        "kimi" => "Kimi".into(),
        "antigravity" => "Antigravity".into(),
        "opencode" => "opencode".into(),
        "pi" => "Pi".into(),
        "qwen" => "Qwen".into(),
        "terminal" => "Terminal".into(),
        other => other.to_string(),
    }
}

/// The sidebar's sections, empty ones left out.
pub fn build(core: &AppCore) -> Vec<Section> {
    let Ok(file) = core.tasks_load() else { return Vec::new() };
    let agents: HashMap<String, AgentView> = core.agents_list().into_iter().map(|a| (a.name.clone(), a)).collect();
    let Ok(sections) = core.project_sections(&[]) else { return Vec::new() };
    let isolated: std::collections::HashSet<String> = bca::sandbox::isolated_agents(&core.cfg.home).into_iter().collect();
    let home = bca::platform::home_dir().to_string_lossy().into_owned();
    let project = |row: bca_app_core::projects::ProjectRow| {
        let conversations = file
            .tasks
            .iter()
            .filter(|t| t.project == row.path)
            .flat_map(|t| t.agents.iter().map(move |a| (t, a)))
            .filter_map(|(t, a)| {
                let view = agents.get(a)?;
                let title = view
                    .label
                    .clone()
                    .or_else(|| view.title.clone())
                    .unwrap_or_else(|| if t.name.is_empty() { a.clone() } else { t.name.clone() });
                Some(Conversation {
                    agent: a.clone(),
                    title,
                    kind: kind_label(&view.kind),
                    kind_id: view.kind.clone(),
                    status: view.status,
                    task: t.id.clone(),
                    auto_feedback: t.auto_feedback,
                    suspended: t.suspended,
                    isolated: isolated.contains(a),
                })
            })
            .collect();
        Project { parent: project_parent(&row.path, &home), name: row.name, path: row.path, starred: row.starred, conversations }
    };
    [("Starred", sections.starred), ("Frequent", sections.frequent), ("Recent", sections.recent), ("All Projects", sections.all)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(label, rows)| Section { label, projects: rows.into_iter().map(&project).collect() })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_opens_its_working_conversation() {
        let c = |agent: &str, status| Conversation {
            agent: agent.into(),
            title: agent.into(),
            kind: "claude".into(),
            kind_id: "claude".into(),
            status,
            task: "t-1".into(),
            auto_feedback: false,
            suspended: false,
            isolated: false,
        };
        let list = [c("a", Status::Idle), c("b", Status::NeedsReply), c("c", Status::Running), c("d", Status::Exited)];
        assert_eq!(working_conversation(&list, None).unwrap().agent, "c");
        assert_eq!(working_conversation(&list[..2], None).unwrap().agent, "b");
        assert_eq!(working_conversation(&list[..1], None).unwrap().agent, "a");
        assert!(working_conversation(&list[3..], None).is_none(), "only exited ones: nothing to show");
        let two = [c("x", Status::Running), c("y", Status::Running)];
        assert_eq!(working_conversation(&two, Some("y")).unwrap().agent, "y", "the working one in front stays");
        assert_eq!(working_conversation(&two, Some("other")).unwrap().agent, "x");
    }

    #[test]
    fn parents_on_both_platforms() {
        assert_eq!(project_parent(r"C:\Users\v\Projects\SAN", r"C:\Users\v"), r"~\Projects");
        assert_eq!(project_parent("/Users/v/Projects/SAN", "/Users/v"), "~/Projects");
    }
}
