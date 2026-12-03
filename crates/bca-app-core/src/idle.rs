//! Closing idle conversations to free memory: which ones are offered, and closing one exactly as the user saw it.
//! Only conversations that finished a turn and wait on a reply are offered (`app_session::idle_offer`), and only
//! after a second click in the UI; each reopens by its saved session id when opened again.

use crate::agents::AgentView;
use crate::resources::Resources;
use bca::agent::{Agent, Kind};
use bca::app_session::{self, Seen};

/// A conversation offered for closing, with what closing it frees.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub seen: Seen,
    /// The name shown for it: the user's label, else its topic, else the agent name.
    pub title: String,
    pub bytes: u64,
    pub processes: usize,
}

/// The conversations to offer, biggest first: measured and offered as they are now (`AgentMem::offer`), still in the
/// agent list as waiting, with no Codex question tool known to be open (`AgentView::pending_questions`).
pub fn candidates(resources: &Resources, agents: &[AgentView]) -> Vec<Candidate> {
    resources
        .agents
        .iter()
        .filter_map(|mem| {
            let seen = mem.offer.clone()?;
            let view = agents.iter().find(|a| a.name == mem.name)?;
            if view.exited || !view.pending_questions.is_empty() {
                return None;
            }
            let title = view.label.clone().or_else(|| view.title.clone()).unwrap_or_else(|| mem.name.clone());
            Some(Candidate { seen, title, bytes: mem.bytes, processes: mem.processes })
        })
        .collect()
}

/// The check `close` runs before every step: a Codex conversation's whole transcript is read again for unanswered
/// question tools; one with any, or where that cannot be known for sure, is left open.
fn no_open_question(record: &Agent) -> Result<(), String> {
    if record.kind != Kind::Codex {
        return Ok(());
    }
    let name = &record.name;
    let open = record
        .named_session()
        .ok_or_else(|| "no session id".to_string())
        .and_then(crate::search::open_codex_questions_now);
    match open {
        Ok(0) => Ok(()),
        Ok(_) => Err(format!("{name} is waiting on an answer to its question; it was left open")),
        Err(why) => Err(format!("Could not confirm {name} has no open question ({why}); it was left open")),
    }
}

/// Ends one idle conversation the user confirmed, as they saw it (`app_session::close_idle`). Blocking: run it off
/// the UI thread, one conversation at a time.
pub fn close(seen: &Seen) -> Result<(), String> {
    app_session::close_idle(seen, &no_open_question)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::{AgentMem, BcaMem};
    use bca::status::Status;

    fn seen(name: &str) -> Seen {
        Seen { name: name.into(), session_id: format!("s-{name}"), rev: 3 }
    }

    fn mem(name: &str, bytes: u64, offered: bool) -> AgentMem {
        AgentMem { name: name.into(), bytes, processes: 2, cpu: 0.0, offer: offered.then(|| seen(name)) }
    }

    fn view(name: &str, status: Status) -> AgentView {
        AgentView {
            name: name.into(),
            kind: "claude".into(),
            cwd: "/p".into(),
            dir_name: "p".into(),
            branch: None,
            title: Some(format!("{name} topic")),
            label: None,
            status,
            status_since: 1,
            last_message: None,
            waiting_for: None,
            pending_questions: Vec::new(),
            pending_question_ids: Vec::new(),
            session_id: Some(format!("s-{name}")),
            exited: status == Status::Exited,
            progress: None,
            progress_error: None,
        }
    }

    fn resources(agents: Vec<AgentMem>) -> Resources {
        Resources {
            agents,
            bca: BcaMem::default(),
            strays: Vec::new(),
            host_total: 0,
            host_used_percent: 0,
            pressure: 1,
            swap_used: 0,
            swap_total: 0,
            warn: false,
        }
    }

    #[test]
    fn only_offered_waiting_conversations_without_open_questions_are_candidates() {
        let r = resources(vec![mem("big", 900, true), mem("busy", 800, false), mem("asked", 700, true), mem("gone", 600, true), mem("small", 100, true)]);
        let asked = AgentView { pending_questions: vec!["Ship?".into()], ..view("asked", Status::NeedsReply) };
        let labelled = AgentView { label: Some("Mine".into()), ..view("small", Status::NeedsReply) };
        let agents = [view("big", Status::NeedsReply), view("busy", Status::Running), asked, view("gone", Status::Exited), labelled];
        let found = candidates(&r, &agents);
        assert_eq!(found.iter().map(|c| c.seen.name.as_str()).collect::<Vec<_>>(), ["big", "small"]);
        assert_eq!(found[0].title, "big topic");
        assert_eq!(found[1].title, "Mine", "the user's label first");
        assert_eq!((found[0].bytes, found[0].processes, found[0].seen.rev), (900, 2, 3));
        // Not in the agent list: not offered.
        assert!(candidates(&resources(vec![mem("unknown", 1, true)]), &agents).is_empty());
    }

    #[test]
    fn the_check_lets_other_kinds_through_and_needs_a_codex_session() {
        let record = |kind: Kind, session: Option<&str>| Agent {
            name: "a".into(), kind, command: "x".into(), cwd: "/p".into(), created_at: 1, status: Status::NeedsReply,
            status_since: 1, window_id: None, pane_id: None, session_id: session.map(Into::into), last_message: None,
            waiting_for: None, approval: None, model: None, effort: None, label: None, prompted: Some(true),
            turn_done: true, rev: 0,
        };
        assert_eq!(no_open_question(&record(Kind::Claude, None)), Ok(()));
        assert!(no_open_question(&record(Kind::Codex, None)).unwrap_err().contains("no session id"));
    }
}
