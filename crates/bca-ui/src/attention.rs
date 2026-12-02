//! What needs the person: the "Waiting for You" list (approvals first, then replies, oldest first) and background
//! notifications. An agent that newly waits gets one notification, only while the window is not in front; the same
//! state (`name|status_since`) never notifies twice. Ported from the web UI's notify.ts.

use bca::status::Status;
use bca_app_core::agents::AgentView;
use std::collections::HashSet;

const BODY_MAX: usize = 80;

pub fn needs_you(a: &AgentView) -> bool {
    matches!(a.status, Status::NeedsApproval | Status::NeedsReply)
}

/// Waiting agents, most urgent first: approvals, then replies; within each, the longest wait first.
pub fn waiting(agents: &[AgentView]) -> Vec<&AgentView> {
    let mut list: Vec<&AgentView> = agents.iter().filter(|a| needs_you(a)).collect();
    list.sort_by_key(|a| (a.status != Status::NeedsApproval, a.status_since));
    list
}

/// The notification text: what is to be approved, or the start of the reply.
pub fn body_of(a: &AgentView) -> String {
    if a.status == Status::NeedsApproval {
        return match &a.waiting_for {
            Some(what) => format!("Needs your approval: {what}"),
            None => "Needs your approval".into(),
        };
    }
    let text = a.last_message.as_deref().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return "Done".into();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= BODY_MAX { text } else { format!("{}…", chars[..BODY_MAX].iter().collect::<String>()) }
}

pub fn title_of(a: &AgentView) -> String {
    a.label.clone().or_else(|| a.title.clone()).unwrap_or_else(|| format!("{} · {}", a.kind, a.dir_name))
}

#[derive(Default)]
pub struct Notifier {
    seen: HashSet<String>,
    primed: bool,
}

impl Notifier {
    /// The agents to notify about now. The first call only records what already waits (no burst at start).
    pub fn changes<'a>(&mut self, agents: &'a [AgentView], window_active: bool) -> Vec<&'a AgentView> {
        let mut fresh = Vec::new();
        for a in agents.iter().filter(|a| needs_you(a)) {
            let key = format!("{}|{}", a.name, a.status_since);
            if self.seen.insert(key) && self.primed && !window_active {
                fresh.push(a);
            }
        }
        self.primed = true;
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, status: Status, since: u64) -> AgentView {
        AgentView {
            name: name.into(),
            kind: "claude".into(),
            cwd: "/p".into(),
            dir_name: "p".into(),
            branch: None,
            title: None,
            label: None,
            status,
            status_since: since,
            last_message: None,
            waiting_for: None,
            pending_questions: Vec::new(),
            pending_question_ids: Vec::new(),
            session_id: None,
            exited: false,
            progress: None,
            progress_error: None,
        }
    }

    #[test]
    fn approvals_come_first_then_the_longest_wait() {
        let agents = vec![agent("r1", Status::NeedsReply, 5), agent("a1", Status::NeedsApproval, 9), agent("r0", Status::NeedsReply, 1)];
        let order: Vec<&str> = waiting(&agents).iter().map(|a| a.name.as_str()).collect();
        assert_eq!(order, ["a1", "r0", "r1"]);
    }

    #[test]
    fn notifies_once_per_state_and_not_at_start_or_in_front() {
        let mut n = Notifier::default();
        let start = vec![agent("x", Status::NeedsReply, 1)];
        assert!(n.changes(&start, false).is_empty(), "what waits at start is not announced");
        let later = vec![agent("x", Status::NeedsReply, 1), agent("y", Status::NeedsApproval, 2)];
        assert_eq!(n.changes(&later, false).len(), 1);
        assert!(n.changes(&later, false).is_empty(), "same state twice");
        let in_front = vec![agent("z", Status::NeedsReply, 3)];
        assert!(n.changes(&in_front, true).is_empty());
    }
}
