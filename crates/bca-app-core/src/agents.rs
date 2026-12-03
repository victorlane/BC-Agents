//! What the sidebar shows: every agent record, corrected against the live tmux panes, plus a watcher
//! that pushes the whole list to the frontend whenever it changes.

use serde::Serialize;
use bca::agent::{self, Agent, PaneInfo};
use bca::topic::{clean_title, hostname};
use bca::status::Status;
use bca::tmux::Tmux;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::events::{Event, EventBus};
use crate::input::InputGates;

const POLL: Duration = Duration::from_millis(500);
const BRANCH_TTL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AgentView {
    pub name: String,
    pub kind: String,
    pub cwd: String,
    pub dir_name: String,
    pub branch: Option<String>,
    /// The conversation's topic from the terminal title, cleaned; `None` when the title says nothing.
    pub title: Option<String>,
    /// The name the user gave it; shown in place of `title`.
    pub label: Option<String>,
    pub status: Status,
    pub status_since: u64,
    pub last_message: Option<String>,
    /// One line on what it waits for (see `Agent::waiting_for`).
    pub waiting_for: Option<String>,
    /// Unanswered question tools in this local Codex session, including while it keeps working.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_questions: Vec<String>,
    /// Stable identities in the same order as pending_questions; scoped by session_id.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_question_ids: Vec<String>,
    /// Claude's session id as the hooks recorded it; Jev's log names turns by it. `None` before the first hook.
    pub session_id: Option<String>,
    pub exited: bool,
    pub progress: Option<bca::supervision::Progress>,
    pub progress_error: Option<String>,
}

/// `branch` is looked up by the caller (it costs a process spawn); `raw_title` is the pane's tmux title.
pub fn build_view(
    agent: &Agent,
    panes: &HashMap<String, PaneInfo>,
    branch: Option<String>,
    raw_title: Option<&str>,
) -> AgentView {
    // The file says what the last hook reported; tmux knows if the pane is gone or dead.
    let status = agent.effective_status(panes);
    let dir_name = Path::new(&agent.cwd).file_name().and_then(|n| n.to_str()).unwrap_or(&agent.cwd).to_string();
    let (progress, progress_error) = match bca::supervision::read(&agent::bca_home(), agent) {
        Ok(value) => (value, None), Err(error) => (None, Some(error)),
    };
    AgentView {
        progress, progress_error,
        name: agent.name.clone(),
        kind: agent.kind.as_str().to_string(),
        cwd: agent.cwd.clone(),
        title: raw_title.and_then(|t| clean_title(t, &dir_name, hostname())),
        label: agent.label.clone(),
        dir_name,
        branch,
        status,
        status_since: agent.status_since,
        last_message: agent.last_message.clone(),
        waiting_for: agent.waiting_for.clone(),
        pending_questions: Vec::new(),
        pending_question_ids: Vec::new(),
        session_id: agent.session_id.clone(),
        exited: status == Status::Exited,
    }
}

#[derive(Default)]
struct Lookup {
    at: Option<Instant>,
    branch: Option<String>,
    running: bool,
}

/// Git branch per directory, refreshed at most once per `BRANCH_TTL`.
///
/// Asking never waits for git: the answer is what the last lookup found (nothing before the first one returns),
/// and a stale directory is looked up on its own thread, one lookup per directory at a time. `git` can sit for as
/// long as a macOS folder-access prompt stays open; when the lookup ran under the lock, on the caller's thread,
/// that froze the whole window.
#[derive(Default)]
pub struct Branches {
    seen: Arc<Mutex<HashMap<String, Lookup>>>,
}

/// Small projection published by the transcript reader. Sidebar and inbox polling never wait for its file reads.
#[derive(Default)]
pub struct PendingQuestions {
    sessions: Mutex<HashMap<String, (String, Vec<crate::search::PendingQuestion>)>>,
}

impl PendingQuestions {
    pub fn replace(&self, agents: &[Agent], pending: HashMap<String, Vec<crate::search::PendingQuestion>>) {
        let next = agents.iter().filter_map(|agent| {
            if agent.kind != agent::Kind::Codex || agent.status == Status::Exited {
                return None;
            }
            let session = agent.session_id.as_ref()?;
            let questions = pending.get(session)?;
            if questions.is_empty() { return None; }
            Some((agent.name.clone(), (session.clone(), questions.clone())))
        }).collect();
        *self.sessions.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }

    fn apply(&self, views: &mut [AgentView]) {
        let pending = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        for view in views {
            view.pending_questions.clear();
            view.pending_question_ids.clear();
            if view.kind != "codex" || view.exited { continue; }
            if let Some((session, questions)) = pending.get(&view.name)
                && view.session_id.as_ref() == Some(session)
            {
                for question in questions {
                    view.pending_questions.push(question.title.clone());
                    view.pending_question_ids.push(question.id.clone());
                }
            }
        }
    }
}

fn git_branch(cwd: &str) -> Option<String> {
    let out = bca::sandbox::git_command(std::path::Path::new(cwd)).ok()?.args(["-C", cwd, "branch", "--show-current"]).output().ok();
    out.filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|b| !b.is_empty())
}

impl Branches {
    fn of(&self, cwd: &str) -> Option<String> {
        self.of_with(cwd, git_branch)
    }

    fn of_with(&self, cwd: &str, look_up: impl FnOnce(&str) -> Option<String> + Send + 'static) -> Option<String> {
        let mut seen = self.seen.lock().unwrap();
        let entry = seen.entry(cwd.to_string()).or_default();
        let fresh = entry.at.is_some_and(|at| at.elapsed() < BRANCH_TTL);
        if !fresh && !entry.running {
            entry.running = true;
            let (seen, cwd) = (Arc::clone(&self.seen), cwd.to_string());
            std::thread::spawn(move || {
                let branch = look_up(&cwd);
                seen.lock().unwrap().insert(cwd, Lookup { at: Some(Instant::now()), branch, running: false });
            });
        }
        entry.branch.clone()
    }
}

/// All agents ordered by name; the frontend decides the display order.
pub fn snapshot(branches: &Branches, pending: &PendingQuestions) -> Vec<AgentView> {
    collect(branches, pending, &Tmux::from_env()).1
}

fn collect(branches: &Branches, pending: &PendingQuestions, tmux: &Tmux) -> (Vec<Agent>, Vec<AgentView>) {
    let (mut agents, _) = agent::list();
    let table = tmux.pane_snapshot(&agents);
    let mut views = Vec::with_capacity(agents.len());
    for agent in &mut agents {
        let status = agent.effective_status(&table.panes);
        let branch = if status == Status::Exited { None } else { branches.of(&agent.cwd) };
        let title = agent.pane_id.as_ref().and_then(|id| table.titles.get(id)).map(String::as_str);
        views.push(build_view(agent, &table.panes, branch, title));
        agent.status = status;
    }
    views.sort_by(|a, b| a.name.cmp(&b.name));
    pending.apply(&mut views);
    leads_at_work(&bca::lead::store::list(&bca::agent::bca_home()), &mut views);
    (agents, views)
}

/// A Lead ends its turn while its workers run (Claude Code then shows its `/goal` as achieved); BC Agents wakes it
/// when one finishes. Until then its conversation counts as working, not as waiting for the user, so the sidebar
/// and Waiting for You do not show a Lead whose goal is still under way as done.
fn leads_at_work(leads: &[bca::lead::engine::Lead], views: &mut [AgentView]) {
    const BUSY: [&str; 4] = ["starting", "working", "checking", "merging"];
    for lead in leads.iter().filter(|l| l.state == bca::lead::engine::LeadState::Running) {
        let Some(agent) = lead.shift.as_ref().and_then(|s| s.agent.as_deref()) else { continue };
        if !lead.workers.iter().any(|w| BUSY.contains(&w.state.as_str())) {
            continue;
        }
        if let Some(view) = views.iter_mut().find(|v| v.name == agent)
            && matches!(view.status, Status::NeedsReply | Status::Idle)
        {
            view.status = Status::Running;
        }
    }
}

pub fn window_title(waiting: usize) -> String {
    let name = crate::config::app_name();
    if waiting == 0 { name.to_string() } else { format!("{name} — {waiting} waiting") }
}

/// Reads every `POLL`, emits [`Event::Agents`] with the whole list only when it changed. Also pumps queued input
/// (the inbox) into panes whose gate is free and delivers task goals to newcomers.
///
/// The window title and Dock badge (`set_attention` in the Tauri app) belong to the UI: it counts the waiting
/// agents and titles its window with [`window_title`].
pub fn spawn_watcher(cfg: Arc<crate::config::Config>, branches: Arc<Branches>, pending: Arc<PendingQuestions>, gates: InputGates, bus: Arc<EventBus>) {
    std::thread::spawn(move || {
        let mut last: Option<Vec<AgentView>> = None;
        let mut input_error = None;
        let mut inbox = bca::inbox::InboxPump::default();
        let mut newcomers = crate::taskgoals::NewcomerWatcher::default();
        let mut prompts = crate::sourcework::PromptPump;
        let mut goal_runs = crate::goalruns::GoalWatcher::default();
        let mut leads = crate::leads::LeadWatcher::default();
        loop {
            let tmux = Tmux::from_env();
            let (records, views) = collect(&branches, &pending, &tmux);
            if last.as_ref() != Some(&views) {
                bus.emit(Event::Agents(views.clone()));
                last = Some(views);
            }
            let result = inbox.tick(&agent::bca_home(), &records, &tmux, |pane, send| {
                // A pane whose gate is held (a keystroke still being written) keeps its message queued for a later
                // tick; the other conversations are served meanwhile.
                gates.try_serialize_input(pane, send).unwrap_or(Ok(()))
            });
            let goals = newcomers.tick(&cfg, &records);
            let items = prompts.tick(&cfg, &records, &tmux, &gates);
            goal_runs.tick(&cfg, &records);
            leads.tick(&cfg, &records);
            let error = result.and(goals).and(items).err();
            if error != input_error {
                if let Some(ref message) = error { eprintln!("bca-app: queued input: {message}"); }
                input_error = error;
            }
            std::thread::sleep(POLL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bca::agent::Kind;
    use std::sync::mpsc;

    fn eventually(mut check: impl FnMut() -> bool) -> bool {
        (0..400).any(|_| check() || { std::thread::sleep(Duration::from_millis(5)); false })
    }

    #[test]
    fn asking_for_a_branch_never_waits_for_git() {
        let branches = Branches::default();
        let (release, held) = mpsc::channel::<()>();
        let (started, starts) = mpsc::channel::<()>();
        let stuck = move |_: &str| { started.send(()).unwrap(); held.recv().ok(); Some("main".to_string()) };
        // git sits in /stuck (a folder-access prompt): the caller gets an answer at once, and so does every other directory.
        assert_eq!(branches.of_with("/stuck", stuck), None);
        starts.recv().unwrap();
        assert_eq!(branches.of_with("/stuck", |_| panic!("a second lookup while the first one runs")), None);
        assert_eq!(branches.of_with("/other", |_| Some("dev".to_string())), None);
        assert!(eventually(|| branches.of_with("/other", |_| Some("dev".to_string())).as_deref() == Some("dev")));
        // Once git returns, the next ask has the branch.
        release.send(()).unwrap();
        assert!(eventually(|| branches.of_with("/stuck", |_| Some("main".to_string())).as_deref() == Some("main")));
    }

    fn agent(name: &str, status: Status, pane: Option<&str>) -> Agent {
        Agent {
            name: name.to_string(),
            kind: Kind::Claude,
            command: "claude".to_string(),
            cwd: "/work/my proj".to_string(),
            created_at: 1,
            status,
            status_since: 42,
            window_id: None,
            pane_id: pane.map(str::to_string),
            session_id: None,
            last_message: Some("done".to_string()),
            waiting_for: Some("Merge it?".to_string()),
            approval: None,
            model: None,
            effort: None,
            label: None, prompted: None, turn_done: false, rev: 0,
        }
    }

    fn panes(list: &[(&str, bool)]) -> HashMap<String, PaneInfo> {
        list.iter().map(|(id, dead)| (id.to_string(), PaneInfo { dead: *dead, window_id: "@1".to_string(), index: 0 })).collect()
    }

    #[test]
    fn live_agent_shows_the_status_from_its_file() {
        let v = build_view(&agent("a", Status::NeedsApproval, Some("%1")), &panes(&[("%1", false)]), Some("main".into()), None);
        assert_eq!(v.status, Status::NeedsApproval);
        assert!(!v.exited);
        assert_eq!(v.dir_name, "my proj");
        assert_eq!(v.branch.as_deref(), Some("main"));
        assert_eq!(v.status_since, 42);
        assert_eq!(v.last_message.as_deref(), Some("done"));
        assert_eq!(v.waiting_for.as_deref(), Some("Merge it?"));
    }

    #[test]
    fn pending_questions_keep_the_real_status_and_follow_only_the_current_codex_session() {
        let mut record = agent("a", Status::Running, Some("%1"));
        record.kind = Kind::Codex;
        record.session_id = Some("session-a".into());
        let pending = PendingQuestions::default();
        pending.replace(std::slice::from_ref(&record), HashMap::from([
            ("session-a".into(), vec![
                crate::search::PendingQuestion { id: "call-a:0".into(), title: "Which one?".into() },
                crate::search::PendingQuestion { id: "call-a:1".into(), title: "Which one?".into() },
            ]),
            ("unrelated".into(), vec![crate::search::PendingQuestion { id: "call-b:0".into(), title: "Another session question".into() }]),
        ]));
        let view = build_view(&record, &panes(&[("%1", false)]), None, None);
        let mut views = vec![view.clone()];
        pending.apply(&mut views);
        assert_eq!(views[0].status, Status::Running);
        assert_eq!(views[0].pending_questions, vec!["Which one?", "Which one?"]);
        assert_eq!(views[0].pending_question_ids, vec!["call-a:0", "call-a:1"]);
        let json = serde_json::to_value(&views[0]).unwrap();
        assert_eq!(json["pending_question_ids"], serde_json::json!(["call-a:0", "call-a:1"]));

        let mut changed = view.clone();
        changed.session_id = Some("session-b".into());
        let mut other_name = view.clone();
        other_name.name = "other-agent".into();
        let mut exited = view.clone();
        exited.exited = true;
        let mut other_kind = view.clone();
        other_kind.kind = "claude".into();
        let mut views = vec![changed, other_name, exited, other_kind];
        pending.apply(&mut views);
        assert!(views.iter().all(|view| view.pending_questions.is_empty() && view.pending_question_ids.is_empty()));

        pending.replace(std::slice::from_ref(&record), HashMap::new());
        let mut answered = vec![view];
        answered[0].pending_questions.push("Old question".into());
        answered[0].pending_question_ids.push("old-call:0".into());
        pending.apply(&mut answered);
        assert!(answered[0].pending_questions.is_empty());
        assert!(answered[0].pending_question_ids.is_empty());
    }

    #[test]
    fn pending_question_snapshot_drops_departed_agents_and_omits_empty_json_fields() {
        let mut record = agent("a", Status::Running, Some("%1"));
        record.kind = Kind::Codex;
        record.session_id = Some("session-a".into());
        let pending = PendingQuestions::default();
        pending.replace(std::slice::from_ref(&record), HashMap::from([("session-a".into(), vec![crate::search::PendingQuestion { id: "call-a:0".into(), title: "Continue?".into() }])]));
        pending.replace(&[], HashMap::new());
        let mut views = vec![build_view(&record, &panes(&[("%1", false)]), None, None)];
        pending.apply(&mut views);
        assert!(views[0].pending_questions.is_empty());
        let json = serde_json::to_value(&views[0]).unwrap();
        assert!(json.get("pending_questions").is_none());
        assert!(json.get("pending_question_ids").is_none());
    }

    #[test]
    fn dead_pane_means_exited_whatever_the_file_says() {
        let v = build_view(&agent("a", Status::Running, Some("%1")), &panes(&[("%1", true)]), None, None);
        assert_eq!(v.status, Status::Exited);
        assert!(v.exited);
    }

    #[test]
    fn missing_pane_means_exited() {
        let v = build_view(&agent("a", Status::Idle, Some("%9")), &panes(&[("%1", false)]), None, None);
        assert!(v.exited);
    }

    #[test]
    fn live_pane_keeps_a_stale_session_end_from_showing_the_resume_banner() {
        let v = build_view(&agent("a", Status::Exited, Some("%1")), &panes(&[("%1", false)]), None, None);
        assert_eq!(v.status, Status::Running);
        assert!(!v.exited);
    }

    #[test]
    fn a_start_with_no_pane_and_no_launch_running_shows_as_exited() {
        // Since #195 such a record is abandoned (its launch died before its session existed), so the view offers
        // Resume. A start whose launch is still running stays Starting; the CLI's session_records tests hold a
        // real launch lock in a temporary home, which this crate's tests cannot do without touching ~/.bca.
        let v = build_view(&agent("never-launched", Status::Starting, None), &panes(&[]), None, None);
        assert!(v.exited);
        assert_eq!(v.status, Status::Exited);
        let started = build_view(&agent("a", Status::Starting, Some("%1")), &panes(&[("%1", false)]), None, None);
        assert!(!started.exited);
    }

    #[test]
    fn json_uses_snake_case_status_names() {
        let v = build_view(&agent("a", Status::NeedsReply, Some("%1")), &panes(&[("%1", false)]), None, None);
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["status"], "needs_reply");
        assert_eq!(json["kind"], "claude");
    }

    #[test]
    fn window_title_counts_waiting_agents() {
        assert_eq!(window_title(0), "BC Agents");
        assert_eq!(window_title(1), "BC Agents — 1 waiting");
        assert_eq!(window_title(3), "BC Agents — 3 waiting");
    }

    #[test]
    fn view_carries_the_cleaned_title() {
        let v = build_view(&agent("a", Status::NeedsReply, Some("%1")), &panes(&[("%1", false)]), None, Some("✳ Garden Simulator"));
        assert_eq!(v.title.as_deref(), Some("Garden Simulator"));
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["title"], "Garden Simulator");
        let v = build_view(&agent("a", Status::NeedsReply, Some("%1")), &panes(&[("%1", false)]), None, Some("my proj"));
        assert_eq!(v.title, None);
    }
}
