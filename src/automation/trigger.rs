//! Triggers: what happened since the last look, as events for the automations waiting on it. The app gathers what
//! it sees ([`Observed`]); [`fire`] compares that with what each trigger has already seen. A trigger looking for the
//! first time only takes note of what is there, so old items, failures and comments never fire.

use super::{Event, When};
use crate::status::Status;
use std::collections::{BTreeMap, BTreeSet};

/// A conversation as the triggers see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSeen {
    pub name: String,
    /// The project folder (a worktree's main checkout).
    pub project: String,
    pub status: Status,
    pub since: u64,
    pub last_message: String,
    /// The automation that started it, if one did.
    pub automation: Option<String>,
}

/// A conversation's pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrSeen {
    pub agent: String,
    pub project: String,
    pub branch: String,
    pub number: u64,
    pub url: String,
    pub failing: Vec<String>,
    /// Review comments as (id, author, where, text).
    pub comments: Vec<(String, String, String, String)>,
}

/// An open item of a task source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemSeen {
    pub id: String,
    pub title: String,
    pub body: String,
    pub link: String,
}

/// Everything looked at in one tick. A `None` (or a missing key) was not looked at this time and changes nothing.
#[derive(Clone, Debug, Default)]
pub struct Observed {
    pub agents: Option<Vec<AgentSeen>>,
    pub prs: Option<Vec<PrSeen>>,
    /// Open items by (source, project).
    pub items: BTreeMap<(String, String), Vec<ItemSeen>>,
    /// Modification time (seconds) of each watched path, 0 when it does not exist.
    pub files: BTreeMap<String, u64>,
    /// Webhook calls as (token, body).
    pub webhooks: Vec<(String, String)>,
}

/// Whether `path` is the project `wanted` (empty: any) or inside it.
fn in_project(wanted: &str, path: &str) -> bool {
    let wanted = wanted.trim_end_matches('/');
    wanted.is_empty() || path == wanted || path.strip_prefix(wanted).is_some_and(|rest| rest.starts_with('/'))
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

/// What is there now for `when`, as (key, summary, detail); `None` when it was not looked at.
fn current(when: &When, own: &str, seen: &Observed) -> Option<Vec<(String, String, String)>> {
    Some(match when {
        When::SourceItem { source, project } => seen
            .items
            .get(&(source.clone(), project.clone()))?
            .iter()
            .map(|i| {
                let detail = [i.title.as_str(), i.body.as_str(), i.link.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
                (format!("item:{}", i.id), format!("New item {} in {source}: {}", i.id, i.title), detail)
            })
            .collect(),
        When::CiFailed { project } => seen
            .prs
            .as_ref()?
            .iter()
            .filter(|p| in_project(project, &p.project) && !p.failing.is_empty())
            .map(|p| {
                let mut failing = p.failing.clone();
                failing.sort();
                let summary = format!("CI failed on {} (pull request #{}, {}): {}", p.branch, p.number, p.agent, failing.join(", "));
                (format!("ci:{}:{}:{}", p.agent, p.number, failing.join(",")), summary, p.url.clone())
            })
            .collect(),
        When::PrReview { project } => seen
            .prs
            .as_ref()?
            .iter()
            .filter(|p| in_project(project, &p.project))
            .flat_map(|p| {
                p.comments.iter().map(move |(id, author, place, body)| {
                    let summary = format!("{author} commented on pull request #{} ({}, branch {})", p.number, p.agent, p.branch);
                    let detail = format!("{}{}\n\n{}", if place.is_empty() { String::new() } else { format!("{place}: ") }, clip(body, 4000), p.url);
                    (format!("comment:{id}"), summary, detail)
                })
            })
            .collect(),
        When::Finished { conversation, project } => seen
            .agents
            .as_ref()?
            .iter()
            .filter(|a| a.automation.as_deref() != Some(own))
            .filter(|a| matches!(a.status, Status::NeedsReply | Status::Exited))
            .filter(|a| conversation.is_empty() || a.name == *conversation)
            .filter(|a| in_project(project, &a.project))
            .map(|a| {
                let how = if a.status == Status::Exited { "ended" } else { "finished its turn" };
                (format!("done:{}:{}", a.name, a.since), format!("{} {how}", a.name), clip(&a.last_message, 2000))
            })
            .collect(),
        When::FileChanged { path } => {
            let modified = *seen.files.get(path)?;
            vec![(format!("file:{modified}"), format!("{path} changed"), String::new())]
        }
        _ => return None,
    })
}

/// The events `when` (a trigger of automation `own`) fires for what is seen now; `memory` holds the keys it has
/// already seen, keyed by the trigger as written. Webhook calls fire every time and remember nothing.
pub fn fire(own: &str, when: &When, seen: &Observed, memory: &mut BTreeMap<String, BTreeSet<String>>, now: i64) -> Vec<Event> {
    if let When::Webhook { token } = when {
        return seen
            .webhooks
            .iter()
            .filter(|(called, _)| called == token)
            .enumerate()
            .map(|(i, (_, body))| Event { key: format!("webhook:{now}:{i}"), summary: "The webhook was called".into(), detail: clip(body, 8000), at: now })
            .collect();
    }
    let Some(now_there) = current(when, own, seen) else { return Vec::new() };
    let keys: BTreeSet<String> = now_there.iter().map(|(k, _, _)| k.clone()).collect();
    let fresh = match memory.insert(when.to_string(), keys) {
        None => return Vec::new(),
        Some(before) => before,
    };
    now_there
        .into_iter()
        .filter(|(key, _, _)| !fresh.contains(key))
        .map(|(key, summary, detail)| Event { key, summary, detail, at: now })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, status: Status, since: u64) -> AgentSeen {
        AgentSeen { name: name.into(), project: "/p/app".into(), status, since, last_message: "All done".into(), automation: None }
    }

    #[test]
    fn a_trigger_first_takes_note_then_fires_only_for_what_is_new() {
        let when = When::SourceItem { source: "work".into(), project: "/p/app".into() };
        let mut memory = BTreeMap::new();
        let item = |id: &str| ItemSeen { id: id.into(), title: format!("Task {id}"), body: "Body".into(), link: String::new() };
        let mut seen = Observed::default();
        assert!(fire("a", &when, &seen, &mut memory, 1).is_empty(), "not looked at");
        assert!(memory.is_empty());
        seen.items.insert(("work".into(), "/p/app".into()), vec![item("t1")]);
        assert!(fire("a", &when, &seen, &mut memory, 2).is_empty(), "already there");
        seen.items.insert(("work".into(), "/p/app".into()), vec![item("t1"), item("t2")]);
        let events = fire("a", &when, &seen, &mut memory, 3);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].summary, "New item t2 in work: Task t2");
        assert!(events[0].detail.starts_with("Task t2\n\nBody"));
        assert!(fire("a", &when, &seen, &mut memory, 4).is_empty());
    }

    #[test]
    fn finished_conversations_fire_once_per_finish_and_never_for_the_automations_own_runs() {
        let when = When::Finished { conversation: String::new(), project: "/p".into() };
        let mut memory = BTreeMap::new();
        let mut seen = Observed { agents: Some(vec![agent("claude-1", Status::Running, 5)]), ..Observed::default() };
        assert!(fire("a", &when, &seen, &mut memory, 1).is_empty());
        let mut own = agent("claude-2", Status::NeedsReply, 9);
        own.automation = Some("a".into());
        seen.agents = Some(vec![agent("claude-1", Status::NeedsReply, 7), own]);
        let events = fire("a", &when, &seen, &mut memory, 2);
        assert_eq!(events.iter().map(|e| e.summary.as_str()).collect::<Vec<_>>(), ["claude-1 finished its turn"]);
        assert!(fire("a", &when, &seen, &mut memory, 3).is_empty());
        seen.agents = Some(vec![agent("claude-1", Status::NeedsReply, 20)]);
        assert_eq!(fire("a", &when, &seen, &mut memory, 4).len(), 1, "a later turn finishes again");
        let elsewhere = When::Finished { conversation: String::new(), project: "/q".into() };
        assert!(fire("a", &elsewhere, &seen, &mut memory, 5).is_empty());
        seen.agents = Some(vec![agent("claude-1", Status::Exited, 30)]);
        assert!(fire("a", &elsewhere, &seen, &mut memory, 6).is_empty(), "other project");
    }

    #[test]
    fn ci_failures_and_review_comments_fire_for_new_ones() {
        let pr = |failing: &[&str], comments: &[&str]| PrSeen {
            agent: "codex-1".into(),
            project: "/p/app".into(),
            branch: "bca/fix/codex-1".into(),
            number: 7,
            url: "https://example/pr/7".into(),
            failing: failing.iter().map(|s| s.to_string()).collect(),
            comments: comments.iter().map(|id| (id.to_string(), "ana".into(), "a.rs:3".into(), "Why?".into())).collect(),
        };
        let (ci, review) = (When::CiFailed { project: String::new() }, When::PrReview { project: "/p/app".into() });
        let mut memory = BTreeMap::new();
        let mut seen = Observed { prs: Some(vec![pr(&[], &["c1"])]), ..Observed::default() };
        assert!(fire("a", &ci, &seen, &mut memory, 1).is_empty() && fire("a", &review, &seen, &mut memory, 1).is_empty());
        seen.prs = Some(vec![pr(&["test", "lint"], &["c1", "c2"])]);
        let failed = fire("a", &ci, &seen, &mut memory, 2);
        assert_eq!(failed[0].summary, "CI failed on bca/fix/codex-1 (pull request #7, codex-1): lint, test");
        let comments = fire("a", &review, &seen, &mut memory, 2);
        assert_eq!(comments.len(), 1);
        assert!(comments[0].detail.starts_with("a.rs:3: Why?"));
        assert!(fire("a", &ci, &seen, &mut memory, 3).is_empty(), "the same failure fires once");
    }

    #[test]
    fn file_changes_and_webhook_calls() {
        let file = When::FileChanged { path: "/p/notes.md".into() };
        let mut memory = BTreeMap::new();
        let mut seen = Observed { files: BTreeMap::from([("/p/notes.md".to_string(), 100)]), ..Observed::default() };
        assert!(fire("a", &file, &seen, &mut memory, 1).is_empty());
        seen.files.insert("/p/notes.md".into(), 120);
        assert_eq!(fire("a", &file, &seen, &mut memory, 2)[0].summary, "/p/notes.md changed");
        let hook = When::Webhook { token: "abc".into() };
        seen.webhooks = vec![("abc".into(), "{\"x\":1}".into()), ("other".into(), String::new())];
        let calls = fire("a", &hook, &seen, &mut memory, 3);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].detail, "{\"x\":1}");
    }
}
