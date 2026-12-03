//! Each task's Goal (what done looks like), Focus (the one thing to push now), Checklist and Notes, in one Markdown
//! file per task under `<home>/goals/`. The user edits it on the progress page; the task's agents read and tick it.
//! Notes is the task's shared space: what one conversation found or decided and the others need to know.
//!
//! Agents learn where the file is through the queued-input inbox, so a message waits until the conversation is
//! free instead of cutting into its work. `known.json` lists, per task, the agents already told (or deliberately
//! left alone when the file was first written), so only agents added later are told on their own.

use crate::config::{Config, write_atomic};
use crate::tasks::TaskFile;
use serde::Serialize;
use bca::agent::{Agent, Kind};
use bca::app_session::{FileStamp, read_optional_text};
use bca::status::Status;
use bca::tmux::Tmux;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

// File read/modify/write sections never hold a pane input gate or wait for a paste.
static GOAL_FILES: Mutex<()> = Mutex::new(());
static KNOWN_FILE: Mutex<()> = Mutex::new(());

type Res<T> = Result<T, String>;

pub const TEMPLATE: &str = "# Goal\n\n\n# Focus\n\n\n# Checklist\n\n\n# Notes\n\n";

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct TaskGoal {
    pub path: String,
    /// Empty when the task has no file yet.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_error: Option<String>,
}

fn dir(home: &Path) -> PathBuf {
    home.join("goals")
}

pub fn path(home: &Path, task_id: &str) -> PathBuf {
    dir(home).join(format!("{task_id}.md"))
}

fn read_text(home: &Path, task_id: &str) -> Res<String> {
    let file = path(home, task_id);
    read_optional_text(&file).map(Option::unwrap_or_default)
        .map_err(|e| format!("Could not read the task file {} ({e})", file.display()))
}

/// A file counts once it says more than the empty template.
fn written(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim();
        !l.is_empty() && !l.starts_with('#')
    })
}

pub fn read_all(home: &Path, file: &TaskFile) -> BTreeMap<String, TaskGoal> {
    file.tasks
        .iter()
        .map(|t| {
            let (text, read_error) = match read_text(home, &t.id) {
                Ok(text) => (text, None),
                Err(error) => (String::new(), Some(error)),
            };
            let goal = TaskGoal { path: path(home, &t.id).display().to_string(), text, read_error };
            (t.id.clone(), goal)
        })
        .collect()
}

fn known_path(home: &Path) -> PathBuf {
    dir(home).join("known.json")
}

fn read_known(home: &Path) -> Res<BTreeMap<String, Vec<String>>> {
    let file = known_path(home);
    let Some(text) = read_optional_text(&file).map_err(|e| format!("read {} failed: {e}", file.display()))? else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_str(&text).map_err(|e| format!("decode {} failed: {e}", file.display()))
}

fn add_known(home: &Path, task_id: &str, names: &[String]) -> Res<()> {
    let _file = KNOWN_FILE.lock().unwrap();
    add_known_locked(home, task_id, names)
}

fn add_known_locked(home: &Path, task_id: &str, names: &[String]) -> Res<()> {
    let mut known = read_known(home)?;
    let list = known.entry(task_id.to_string()).or_default();
    for name in names {
        if !list.contains(name) {
            list.push(name.clone());
        }
    }
    let text = serde_json::to_string_pretty(&known).map_err(|e| format!("encode goals/known.json failed: {e}"))?;
    write_atomic(&known_path(home), &text)
}

fn ensure_dir(home: &Path) -> Res<()> {
    std::fs::create_dir_all(dir(home)).map_err(|e| format!("create {} failed: {e}", dir(home).display()))
}

/// Saving the first real content leaves the task's current agents alone (they are told only when the user asks);
/// agents added after that are told automatically.
#[derive(Serialize, Debug, PartialEq)]
pub struct Saved {
    /// False when the file no longer says what the editor started from: nothing was written.
    pub saved: bool,
    /// The file as it is now: the saved text, or what a conversation made of it meanwhile.
    pub goal: TaskGoal,
}

/// Saves the user's edit made on top of `expected`. The task's agents tick and annotate the same file, so an
/// edit begun before their change would silently undo it; such a save is refused and the current file handed back.
pub fn save(cfg: &Config, file: &TaskFile, task_id: &str, expected: &str, text: &str) -> Res<Saved> {
    let _files = GOAL_FILES.lock().unwrap();
    let task = file.tasks.iter().find(|t| t.id == task_id).ok_or("task not found")?;
    ensure_dir(&cfg.home)?;
    let target = path(&cfg.home, task_id);
    let shown = target.display().to_string();
    let current = read_text(&cfg.home, task_id)?;
    if current != expected {
        return Ok(Saved { saved: false, goal: TaskGoal { path: shown, text: current, read_error: None } });
    }
    if !written(&current) {
        add_known(&cfg.home, task_id, &task.agents)?;
    }
    // The agents append lines to this file; a last line without its newline would get the next note glued to it.
    let text = if text.is_empty() || text.ends_with('\n') { text.to_string() } else { format!("{text}\n") };
    write_atomic(&target, &text)?;
    Ok(Saved { saved: true, goal: TaskGoal { path: shown, text, read_error: None } })
}

pub fn draft_note(path: &str) -> String {
    format!(
        "Read {path} first. If it already has content for the task, keep it as it is and tell me someone already wrote it. If it is still empty or only has the headings, draft it from this task's conversation so far: under \"# Goal\", one or two sentences on what done looks like; under \"# Focus\", the one thing to push now; under \"# Checklist\", one `- [ ] ` line per step, `- [x] ` for steps already done; under \"# Notes\", one `- date note` line each, or leave it empty. Change only this task file, read it again before saving, and tell me when you are done so I can review it."
    )
}

/// `name` is the agent being told: checklist lines ending in ` @<name>` are the ones given to it.
pub fn share_note(path: &str, name: &str) -> String {
    format!(
        "This task's goal, focus and checklist are in {path}. Read it before you start; when you finish a checklist step, change that line's `- [ ]` to `- [x]`; if you think the goal or focus should change, ask me before changing it. Checklist lines ending in `@name` are already given to that conversation, and your name in BC Agents is `{name}`: do not work on lines with another name. Do not take an unassigned line just because it is free: wait until I give it to you, or until it is exactly what you are already doing, and then add ` @{name}` to the end of that line before you start. The \"# Notes\" section at the end of the file is shared by this task's conversations: for findings, decisions and pitfalls the others need to know, add a `- date note` line under it (add the heading if it is missing). Only append; do not change what others wrote."
    )
}

pub fn assign_note(path: &str, item: &str, name: &str) -> String {
    format!(
        "This checklist item of the task is yours: \"{item}\". The task file is {path}; read it before you start: the goal, the focus, and what other conversations found under \"# Notes\". The line already ends in `@{name}` (your name in BC Agents), which marks it as yours; lines with another name belong to other conversations, do not work on them. When done, change the line's `- [ ]` to `- [x]`, and add findings the other conversations need under \"# Notes\" as a `- date note` line."
    )
}

pub fn unassign_note(path: &str, item: &str, to: &str) -> String {
    format!(
        "The checklist item \"{item}\" now goes to `@{to}`; you no longer need to do it. If you already started, stop here and add a line under \"# Notes\" in the task file {path} saying how far you got and what you left behind."
    )
}

/// A checklist line (`- [ ] …`, `* [x] …`) split into whether it is ticked and the byte offset where its text
/// starts. Matches the page's own rule in `app/src/progress.ts`, so the nth item here is the nth row there.
fn item(line: &str) -> Option<(bool, usize)> {
    let rest = line.trim_start();
    let rest = rest.strip_prefix(['-', '*', '+'])?.strip_prefix(' ')?;
    let (done, rest) = match rest.strip_prefix("[ ]") {
        Some(rest) => (false, rest),
        None => (true, rest.strip_prefix("[x]").or_else(|| rest.strip_prefix("[X]"))?),
    };
    (rest.starts_with(char::is_whitespace) && rest.chars().count() > 1).then(|| (done, line.len() - rest.len()))
}

/// Where the ` @conversation-name` at the end of an item's text starts, if it has one. Markdown marks around it do not count.
fn owner_start(text: &str) -> Option<usize> {
    let body = text.trim_end();
    let at = body.rfind(char::is_whitespace)?;
    let token = body[at..].trim_start().replace("**", "").replace('`', "");
    (token.len() > 1 && token.starts_with('@') && !body[..at].trim().is_empty()).then_some(at)
}

/// An item's text as the page shows it: no Markdown marks, no owner.
fn as_shown(text: &str) -> String {
    let text = &text[..owner_start(text).unwrap_or(text.len())];
    text.replace("**", "").replace('`', "").trim().to_string()
}

/// `text` with its `index`th checklist line given to `name`, and who had that line before. `expect` is the line as
/// the page showed it when the user clicked: the file is also edited by the agents, so a line that moved or
/// changed since is refused.
fn with_owner(text: &str, index: usize, expect: &str, name: &str) -> Res<(String, Option<String>)> {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let stale = || "The checklist just changed; click again".to_string();
    let (at, (done, start)) =
        lines.iter().enumerate().filter_map(|(n, l)| Some((n, item(l)?))).nth(index).ok_or_else(stale)?;
    let body = &lines[at][start..];
    if as_shown(body) != expect {
        return Err(stale());
    }
    if done {
        return Err("This item is already done".into());
    }
    let owner = owner_start(body);
    let before = owner.map(|o| body[o..].trim().replace("**", "").replace('`', "").trim_start_matches('@').to_string());
    let kept = body[..owner.unwrap_or(body.len())].trim_end();
    lines[at] = format!("{}{kept} @{name}", &lines[at][..start]);
    Ok((lines.join("\n"), before))
}

fn can_queue(agent: &Agent) -> bool {
    matches!(agent.kind, Kind::Codex | Kind::Claude) && matches!(agent.status, Status::Running | Status::Idle | Status::NeedsReply)
}

fn queue(cfg: &Config, agent: &Agent, task_id: &str, text: &str) -> Res<()> {
    let id = format!("goal-{task_id}-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    bca::inbox::enqueue(&cfg.home, agent, &id, text, None, None).map(|_| ())
}

/// How a message gets to a conversation right now.
enum Way {
    /// Through the queued-input inbox: delivered once the conversation is free.
    Queue,
    /// Straight into this pane. Only for a Codex conversation nobody has typed in yet: Codex starts its session on
    /// the first prompt, so the inbox has no session to follow, but its empty welcome composer is on screen.
    Paste(String),
}

fn way(agent: &Agent, tmux: &Tmux) -> Option<Way> {
    if can_queue(agent) {
        return Some(Way::Queue);
    }
    let fresh = agent.kind == Kind::Codex && agent.status == Status::Starting && agent.session_id.is_none();
    let pane = agent.pane_id.as_deref().filter(|_| fresh)?;
    bca::bridge::codex_welcome(tmux, pane).then(|| Way::Paste(pane.to_string()))
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState { Queued, Written, Unknown, Unavailable }

#[derive(Serialize, Debug, PartialEq)]
pub struct Notification {
    pub agent: String,
    pub state: DeliveryState,
    pub previous: bool,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Told { pub notifications: Vec<Notification> }

#[derive(Serialize, Debug, PartialEq)]
pub struct Assigned { pub goal: TaskGoal, pub notifications: Vec<Notification> }

fn deliver(cfg: &Config, agent: &Agent, task_id: &str, text: &str, way: &Way, tmux: &Tmux, ptys: &crate::pty::Ptys) -> Res<DeliveryState> {
    match way {
        Way::Queue => queue(cfg, agent, task_id, text).map(|_| DeliveryState::Queued),
        Way::Paste(pane) => ptys.serialize_input(pane, || {
            let current = bca::agent::load(&agent.name)?.ok_or("conversation disappeared")?;
            if current.created_at != agent.created_at || current.pane_id != agent.pane_id
                || current.session_id != agent.session_id || current.cwd != agent.cwd || current.kind != agent.kind
                || !bca::bridge::codex_welcome(tmux, pane)
            {
                return Err("conversation changed or has a draft; message not sent".into());
            }
            let screen = tmux.run(["capture-pane", "-e", "-p", "-t", pane])?;
            if !bca::inbox::composer_empty_at(agent.kind, &screen, bca::inbox::cursor(tmux, pane)) {
                return Err("conversation has a draft; message not sent".into());
            }
            // Codex may fold a long first prompt into a paste summary. Its visible text is not
            // a receipt of the complete prompt; retain the established welcome-page first send.
            Ok(if bca::bridge::send(tmux, pane, text).is_ok() { DeliveryState::Written } else { DeliveryState::Unknown })
        }).and_then(|sent| sent),
    }
}

/// The task's agents as live records with their current status; ones whose record is gone are left out.
fn live(task_agents: &[String], records: &[Agent]) -> Vec<Agent> {
    task_agents.iter().filter_map(|n| records.iter().find(|r| &r.name == n).cloned()).collect()
}

/// `draft`: one agent (an idle one first) writes the first version. Otherwise every agent is told where it is.
/// Returns the actual submission result for each selected conversation.
pub fn tell(cfg: &Config, file: &TaskFile, task_id: &str, draft: bool, records: &[Agent], tmux: &Tmux, ptys: &crate::pty::Ptys) -> Res<Told> {
    let task = file.tasks.iter().find(|t| t.id == task_id).ok_or("task not found")?;
    ensure_dir(&cfg.home)?;
    let target = path(&cfg.home, task_id);
    {
        let _files = GOAL_FILES.lock().unwrap();
        match std::fs::File::create_new(&target) {
            Ok(mut file) => file.write_all(TEMPLATE.as_bytes()).map_err(|e| format!("write {} failed: {e}", target.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => { read_text(&cfg.home, task_id)?; }
            Err(e) => return Err(format!("create {} failed: {e}", target.display())),
        }
    }
    let shown = target.display().to_string();
    let mut agents: Vec<(Agent, Way)> =
        live(&task.agents, records).into_iter().filter_map(|a| way(&a, tmux).map(|w| (a, w))).collect();
    if draft && agents.is_empty() {
        return Err("No Claude or Codex conversation in this task can take messages".into());
    }
    if draft {
        // A conversation nobody has talked to has nothing to draft from; it writes only when it is the only one.
        agents.sort_by_key(|(a, w)| (matches!(w, Way::Paste(_)), a.status != Status::Idle));
        agents.truncate(1);
    }
    // Persist the deliberate foreground attempt before sending. A later metadata failure must
    // not make the newcomer poll automatically repeat a message already submitted here.
    add_known(&cfg.home, task_id, &task.agents)?;
    let mut notifications = Vec::new();
    for (agent, way) in &agents {
        let text = if draft { draft_note(&shown) } else { share_note(&shown, &agent.name) };
        let state = deliver(cfg, agent, task_id, &text, way, tmux, ptys).unwrap_or(DeliveryState::Unavailable);
        notifications.push(Notification { agent: agent.name.clone(), state, previous: false });
    }
    if !draft {
        for name in &task.agents {
            if !notifications.iter().any(|n| &n.agent == name) {
                notifications.push(Notification { agent: name.clone(), state: DeliveryState::Unavailable, previous: false });
            }
        }
    }
    Ok(Told { notifications })
}

/// Gives one checklist line to one of the task's conversations: the line gets ` @<name>` at its end (replacing an
/// earlier owner) and that conversation is told. A conversation that had the line before is told it no longer
/// does; the rest learn it from the file.
#[allow(clippy::too_many_arguments)]
pub fn assign(cfg: &Config, file: &TaskFile, task_id: &str, index: usize, expect: &str, name: &str, records: &[Agent], tmux: &Tmux, ptys: &crate::pty::Ptys) -> Res<Assigned> {
    let task = file.tasks.iter().find(|t| t.id == task_id).ok_or("task not found")?;
    let members = live(&task.agents, records);
    let agent = members.iter().find(|a| a.name == name).ok_or("This conversation is not in this task")?;
    let way = way(agent, tmux).ok_or("This conversation cannot take messages right now")?;
    let target = path(&cfg.home, task_id);
    let (text, before) = {
        let _files = GOAL_FILES.lock().unwrap();
        let (text, before) = with_owner(&read_text(&cfg.home, task_id)?, index, expect, name)?;
        write_atomic(&target, &text)?;
        (text, before)
    };
    let shown = target.display().to_string();
    // The ownership edit is already saved. Notification failures must not hide that result.
    let state = deliver(cfg, agent, task_id, &assign_note(&shown, expect, name), &way, tmux, ptys)
        .unwrap_or(DeliveryState::Unavailable);
    let mut notifications = vec![Notification { agent: name.to_string(), state, previous: false }];
    if let Some(old_name) = before.filter(|old| old != name) {
        let state = members.iter().find(|a| a.name == old_name && can_queue(a))
            .map(|old| queue(cfg, old, task_id, &unassign_note(&shown, expect, name))
                .map(|_| DeliveryState::Queued).unwrap_or(DeliveryState::Unavailable))
            .unwrap_or(DeliveryState::Unavailable);
        notifications.push(Notification { agent: old_name, state, previous: true });
    }
    Ok(Assigned { goal: TaskGoal { path: shown, text, read_error: None }, notifications })
}

#[derive(Default)]
pub struct NewcomerWatcher {
    settled: Option<([Option<FileStamp>; 2], Instant)>,
}

impl NewcomerWatcher {
    pub fn tick(&mut self, cfg: &Config, records: &[Agent]) -> Res<()> {
        let stamp = |path: &Path| match FileStamp::read(path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("inspect {} failed: {e}", path.display())),
        };
        let tasks = stamp(&crate::tasks::file_path(cfg))?;
        let members = if tasks.is_some() { stamp(&known_path(&cfg.home))? } else { None };
        let before = [tasks, members];
        if self.settled.as_ref().is_some_and(|(last, checked)| *last == before && checked.elapsed() < Duration::from_secs(60)) {
            return Ok(());
        }
        self.settled = None;
        if tell_newcomers(cfg, records)? {
            // A membership edit during the scan must be visible on the next poll.
            self.settled = Some((before, Instant::now()));
        }
        Ok(())
    }
}

/// Return whether task membership is settled. A starting or missing conversation can become ready on any poll.
fn tell_newcomers(cfg: &Config, records: &[Agent]) -> Res<bool> {
    let Some(file) = crate::tasks::read(cfg)? else { return Ok(true) };
    let known = read_known(&cfg.home)?;
    let mut first_error = None;
    let mut settled = true;
    let by_name: HashMap<&str, &Agent> = records.iter().map(|a| (a.name.as_str(), a)).collect();
    for task in &file.tasks {
        let Some(seen) = known.get(&task.id) else { continue };
        for name in task.agents.iter().filter(|name| !seen.contains(name)) {
            // Serialize only this decision/enqueue/update, not the full background poll.
            let _known_file = KNOWN_FILE.lock().unwrap();
            let known = read_known(&cfg.home)?;
            let Some(seen) = known.get(&task.id) else { continue };
            if seen.contains(name) { continue; }
            let Some(agent) = by_name.get(name.as_str()) else { settled = false; continue };
            if !matches!(agent.kind, Kind::Codex | Kind::Claude) {
                add_known_locked(&cfg.home, &task.id, std::slice::from_ref(name))?;
                continue;
            }
            if !can_queue(agent) {
                settled = false;
                continue;
            }
            let text = match read_text(&cfg.home, &task.id) {
                Ok(text) => text,
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            if written(&text) {
                let note = share_note(&path(&cfg.home, &task.id).display().to_string(), name);
                if let Err(error) = bca::inbox::enqueue_introduction(&cfg.home, agent, &task.id, &note) {
                    first_error.get_or_insert_with(|| format!("task {} to {name}: {error}", task.id));
                    continue;
                }
            }
            add_known_locked(&cfg.home, &task.id, std::slice::from_ref(name))?;
        }
    }
    first_error.map_or(Ok(settled), Err)
}

#[cfg(all(test, unix))] // Unix fixtures: fake sh agents, file modes
mod tests {
    use super::*;

    #[test]
    fn only_text_beyond_the_headings_counts_as_written() {
        assert!(!written(TEMPLATE));
        assert!(!written(""));
        assert!(written("# Goal\nGet an offer\n"));
        assert!(written("# Checklist\n- [ ] Apply to ten companies\n"));
        // Files written before the headings were English still count.
        assert!(!written("# 终点\n\n\n# 重点\n\n\n# 清单\n\n\n# 记录\n\n"));
        assert!(written("# 终点\n拿到 offer\n"));
    }

    #[test]
    fn notes_name_the_file() {
        assert!(draft_note("/h/goals/t-1.md").contains("/h/goals/t-1.md"));
        assert!(share_note("/h/goals/t-1.md", "codex-a").contains("/h/goals/t-1.md"));
        // Both tell the conversation about the shared notes, and the template has the heading they point at.
        assert!(draft_note("/h/goals/t-1.md").contains("# Notes") && share_note("/h/goals/t-1.md", "codex-a").contains("# Notes"));
        // A conversation is told its own name, so it can tell its lines from the others'.
        assert!(share_note("/h/goals/t-1.md", "codex-a").contains("@codex-a"));
        // Being told about the file is not being handed its open lines (a real Claude took one on this note alone).
        assert!(share_note("/h/goals/t-1.md", "codex-a").contains("Do not take an unassigned line just because it is free"));
        assert!(assign_note("/h/goals/t-1.md", "Apply to ten", "codex-a").contains("\"Apply to ten\""));
        assert!(TEMPLATE.contains("# Notes") && !written(TEMPLATE));
    }

    const LIST: &str = "# Goal\nGet an offer\n\n# Checklist\n- [x] Update the CV\n- [ ] **Apply to ten** @codex-a\n* [ ] Ask for a `referral`\n\n# Notes\n- 11-19 Company A stopped hiring\n";

    #[test]
    fn giving_a_line_marks_only_that_line() {
        let (out, before) = with_owner(LIST, 2, "Ask for a referral", "claude-b").unwrap();
        assert_eq!(out, LIST.replace("* [ ] Ask for a `referral`", "* [ ] Ask for a `referral` @claude-b"));
        assert_eq!(before, None);
    }

    #[test]
    fn giving_a_line_again_replaces_its_owner() {
        // Who had it comes back, so that conversation can be told to stop.
        let (out, before) = with_owner(LIST, 1, "Apply to ten", "claude-b").unwrap();
        assert_eq!(out, LIST.replace("**Apply to ten** @codex-a", "**Apply to ten** @claude-b"));
        assert_eq!(before.as_deref(), Some("codex-a"));
        assert!(unassign_note("/h/goals/t-1.md", "Apply to ten", "claude-b").contains("@claude-b"));
    }

    #[test]
    fn a_line_that_changed_or_is_done_is_refused() {
        // The agents edit the same file: the row the user clicked may have moved or been ticked meanwhile.
        assert!(with_owner(LIST, 1, "Ask for a referral", "claude-b").is_err());
        assert!(with_owner(LIST, 7, "Apply to ten", "claude-b").is_err());
        assert_eq!(with_owner(LIST, 0, "Update the CV", "claude-b").unwrap_err(), "This item is already done");
    }

    #[test]
    fn only_a_trailing_at_word_after_some_text_is_an_owner() {
        assert_eq!(as_shown("Apply to ten @codex-a"), "Apply to ten");
        assert_eq!(as_shown("@codex-a"), "@codex-a");
        assert_eq!(as_shown("Send a@b.com the letter"), "Send a@b.com the letter");
    }

    #[test]
    fn a_save_begun_before_a_conversation_changed_the_file_is_refused() {
        let home = std::env::temp_dir().join(format!("bca-taskgoals-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cfg = Config { home: home.clone(), socket: "s".into(), bca_bin: "bca".into(), user_statusline: None };
        let task = crate::tasks::Task { id: "t-1".into(), project: "/w".into(), name: "Job hunt".into(), auto_name: false, created_at: 0, agents: vec![] };
        let file = TaskFile { tasks: vec![task], ..TaskFile::default() };
        let opened = "# Checklist\n- [ ] Apply to ten\n";
        // The first save starts from no file at all.
        assert!(save(&cfg, &file, "t-1", "", opened).unwrap().saved);

        // A conversation ticks the line while the user is still typing on top of what they opened.
        let ticked = "# Checklist\n- [x] Apply to ten\n";
        std::fs::write(path(&home, "t-1"), ticked).unwrap();
        let mine = "# Goal\nGet an offer\n\n# Checklist\n- [ ] Apply to ten\n";
        let refused = save(&cfg, &file, "t-1", opened, mine).unwrap();
        assert_eq!((refused.saved, refused.goal.text.as_str()), (false, ticked));
        assert_eq!(read_text(&home, "t-1").unwrap(), ticked);

        // Saved again on top of the file as it is now, it goes through.
        let merged = "# Goal\nGet an offer\n\n# Checklist\n- [x] Apply to ten\n";
        assert!(save(&cfg, &file, "t-1", ticked, merged).unwrap().saved);
        assert_eq!(read_text(&home, "t-1").unwrap(), merged);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn known_agents_accumulate_without_duplicates() {
        let home = std::env::temp_dir().join(format!("bca-taskgoals-{}", std::process::id()));
        std::fs::create_dir_all(dir(&home)).unwrap();
        add_known(&home, "t-1", &["a".into(), "b".into()]).unwrap();
        add_known(&home, "t-1", &["b".into(), "c".into()]).unwrap();
        assert_eq!(read_known(&home).unwrap()["t-1"], ["a", "b", "c"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_goal_that_cannot_be_decoded_survives_a_save_from_an_empty_editor() {
        let (cfg, file) = fixture("unreadable");
        let target = path(&cfg.home, "t-1");
        let original = [0xff, 0xfe, b'A'];
        std::fs::write(&target, original).unwrap();
        let shown = &read_all(&cfg.home, &file)["t-1"];
        assert!(shown.read_error.as_deref().unwrap().contains("t-1.md"));
        assert!(save(&cfg, &file, "t-1", "", "replacement").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), original);
        assert!(tell(&cfg, &file, "t-1", true, &[], &Tmux::from_env(), &crate::pty::Ptys::default()).is_err());
        assert!(!known_path(&cfg.home).exists());
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn malformed_known_members_survive_an_attempt_to_add_a_new_member() {
        let (cfg, _) = fixture("malformed-known");
        let original = "{truncated";
        std::fs::write(known_path(&cfg.home), original).unwrap();
        assert!(add_known(&cfg.home, "t-1", &["agent-b".into()]).is_err());
        assert_eq!(std::fs::read_to_string(known_path(&cfg.home)).unwrap(), original);
        std::fs::remove_dir_all(cfg.home).unwrap();
    }
    fn fixture(label: &str) -> (Config, TaskFile) {
        let home = std::env::temp_dir().join(format!("bca-goals-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        ensure_dir(&home).unwrap();
        let cfg = Config { home, socket: "goals-test".into(), bca_bin: "bca".into(), user_statusline: None };
        let task = crate::tasks::Task { id: "t-1".into(), project: "/w".into(), name: "task".into(), auto_name: false, created_at: 0, agents: vec!["codex-test".into()] };
        (cfg, TaskFile { tasks: vec![task], ..TaskFile::default() })
    }

    fn test_agent() -> Agent {
        serde_json::from_value(serde_json::json!({
            "name": "codex-test", "kind": "codex", "command": "codex", "cwd": "/w",
            "created_at": 1, "status": "starting", "status_since": 1,
            "window_id": "@1", "pane_id": "%1", "session_id": null,
            "last_message": null, "waiting_for": null, "model": null, "effort": null, "label": null
        })).unwrap()
    }

    #[test]
    fn batch_results_preserve_successes_and_assignment_keeps_saved_file_on_notify_failure() {
        let (cfg, mut file) = fixture("outcomes");
        let mut records = Vec::new();
        for name in ["first", "blocked", "last"] {
            let mut a = test_agent();
            a.name = name.into(); a.status = Status::Idle; a.session_id = Some(format!("native-{name}"));
            records.push(a);
        }
        file.tasks[0].agents = records.iter().map(|a| a.name.clone()).collect();
        std::fs::create_dir_all(cfg.home.join("inbox")).unwrap();
        std::fs::write(cfg.home.join("inbox/blocked"), "not a directory").unwrap();
        let ptys = crate::pty::Ptys::default();
        let tmux = Tmux::from_env();
        let told = tell(&cfg, &file, "t-1", false, &records, &tmux, &ptys).unwrap();
        assert_eq!(told.notifications.iter().map(|n| n.state).collect::<Vec<_>>(),
            [DeliveryState::Queued, DeliveryState::Unavailable, DeliveryState::Queued]);
        assert_eq!(read_known(&cfg.home).unwrap()["t-1"], file.tasks[0].agents);
        for name in ["first", "last"] {
            assert_eq!(std::fs::read_dir(cfg.home.join("inbox").join(name)).unwrap()
                .filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|e| e == "json")).count(), 1);
        }
        std::fs::write(path(&cfg.home, "t-1"), "# Checklist\n- [ ] work @first\n").unwrap();
        let assigned = assign(&cfg, &file, "t-1", 0, "work", "blocked", &records, &tmux, &ptys).unwrap();
        assert!(assigned.goal.text.contains("work @blocked"));
        assert_eq!(read_text(&cfg.home, "t-1").unwrap(), assigned.goal.text);
        assert_eq!(assigned.notifications[0].state, DeliveryState::Unavailable);
        assert!(assigned.notifications[1].previous);
        assert_eq!(assigned.notifications[1].state, DeliveryState::Queued);
        let drafted = tell(&cfg, &file, "t-1", true, &records, &tmux, &ptys).unwrap();
        assert_eq!(drafted.notifications.len(), 1);
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn a_blocked_newcomer_does_not_starve_the_next_conversation() {
        let (cfg, mut file) = fixture("blocked-newcomer");
        let mut first = test_agent();
        first.name = "blocked".into();
        first.status = Status::Idle;
        first.session_id = Some("newcomer-test-first".into());
        let mut second = first.clone();
        second.name = "ready".into();
        second.session_id = Some("newcomer-test-second".into());
        file.tasks[0].agents = vec![first.name.clone(), second.name.clone()];
        std::fs::write(cfg.home.join("tasks.json"), serde_json::to_vec(&file).unwrap()).unwrap();
        std::fs::write(path(&cfg.home, "t-1"), "# Focus\nVerify\n").unwrap();
        add_known(&cfg.home, "t-1", &[]).unwrap();
        std::fs::create_dir_all(cfg.home.join("inbox")).unwrap();
        let blocked = cfg.home.join("inbox/blocked");
        std::fs::write(&blocked, "preserve").unwrap();
        let agents = [first, second];
        let error = tell_newcomers(&cfg, &agents).unwrap_err();
        assert_eq!(read_known(&cfg.home).unwrap()["t-1"], ["ready"]);
        assert!(error.contains("blocked"), "{error}");
        assert_eq!(std::fs::read_to_string(&blocked).unwrap(), "preserve");
        std::fs::rename(&blocked, cfg.home.join("original")).unwrap();
        tell_newcomers(&cfg, &agents).unwrap();
        assert_eq!(read_known(&cfg.home).unwrap()["t-1"], ["ready", "blocked"]);
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn recovering_the_membership_index_reuses_the_existing_introduction_receipt() {
        let (cfg, file) = fixture("intro-recovery");
        let mut agent = test_agent();
        agent.status = Status::Idle;
        agent.session_id = Some("newcomer-test-original".into());
        std::fs::write(cfg.home.join("tasks.json"), serde_json::to_vec(&file).unwrap()).unwrap();
        std::fs::write(path(&cfg.home, "t-1"), "# Focus\nVerify\n").unwrap();
        add_known(&cfg.home, "t-1", &[]).unwrap();
        let before = std::fs::read(known_path(&cfg.home)).unwrap();
        // A released version already wrote a timestamped receipt, then stopped before recording membership.
        let text = share_note(&path(&cfg.home, "t-1").display().to_string(), &agent.name);
        let old_id = "goal-t-1-12345";
        bca::inbox::enqueue(&cfg.home, &agent, old_id, &text, None, None).unwrap();
        bca::inbox::cancel(&cfg.home, &agent.name, old_id).unwrap();
        let inbox = cfg.home.join("inbox").join(&agent.name);
        let count = || std::fs::read_dir(&inbox).unwrap().filter_map(Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json")).count();
        tell_newcomers(&cfg, std::slice::from_ref(&agent)).unwrap();
        assert_eq!(count(), 1);
        assert_eq!(bca::inbox::receipt(&cfg.home, &agent.name, old_id).unwrap().phase, bca::inbox::Phase::Cancelled);
        // Reusing the display name for a different native conversation still needs its own introduction.
        std::fs::write(known_path(&cfg.home), before).unwrap();
        agent.session_id = Some("newcomer-test-replacement".into());
        tell_newcomers(&cfg, std::slice::from_ref(&agent)).unwrap();
        assert_eq!(count(), 2);
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn settled_memberships_wake_on_file_changes_and_pending_members_wake_on_readiness() {
        let (cfg, mut file) = fixture("watch-new-members");
        file.tasks[0].agents.clear();
        crate::tasks::write(&cfg, &file).unwrap();
        std::fs::write(path(&cfg.home, "t-1"), "# Focus\nVerify\n").unwrap();
        add_known(&cfg.home, "t-1", &[]).unwrap();
        let mut watcher = NewcomerWatcher::default();
        watcher.tick(&cfg, &[]).unwrap();
        let initial = watcher.settled.as_ref().unwrap().1;
        watcher.tick(&cfg, &[]).unwrap();
        assert_eq!(watcher.settled.as_ref().unwrap().1, initial);
        watcher.settled.as_mut().unwrap().1 = initial - Duration::from_secs(61);
        watcher.tick(&cfg, &[]).unwrap();
        assert!(watcher.settled.as_ref().unwrap().1 >= initial);
        file.tasks[0].agents.push("codex-test".into());
        crate::tasks::write(&cfg, &file).unwrap();
        watcher.tick(&cfg, &[]).unwrap();
        assert!(watcher.settled.is_none());
        let mut agent = test_agent();
        watcher.tick(&cfg, std::slice::from_ref(&agent)).unwrap();
        assert!(watcher.settled.is_none());
        agent.status = Status::Idle;
        agent.session_id = Some("watch-new-members-session".into());
        watcher.tick(&cfg, std::slice::from_ref(&agent)).unwrap();
        assert_eq!(read_known(&cfg.home).unwrap()["t-1"], ["codex-test"]);
        watcher.tick(&cfg, std::slice::from_ref(&agent)).unwrap();
        std::fs::write(known_path(&cfg.home), "broken registry").unwrap();
        assert!(watcher.tick(&cfg, &[agent]).unwrap_err().contains("known.json"));
        assert_eq!(std::fs::read_to_string(known_path(&cfg.home)).unwrap(), "broken registry");
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn welcome_first_prompt_submits_even_when_codex_folds_the_paste() {
        const CHILD: &str = "BCA_GOAL_WELCOME_TEST";
        if std::env::var_os(CHILD).is_none() {
            // Isolate BCA_HOME/TMUX from the rest of this multithreaded test binary.
            let (cfg, _) = fixture("welcome");
            let fake = cfg.home.join("tmux");
            std::fs::write(&fake, r##"#!/usr/bin/env python3
import os, pathlib, sys
p=pathlib.Path(os.environ['BCA_HOME']); a=sys.argv[5:]
with (p/'commands').open('a') as f: f.write(a[0]+'\n')
if a[0]=='capture-pane': print((p/'screen').read_text())
elif a[0]=='set-buffer': (p/'buffer').write_text(a[a.index('--')+1])
elif a[0]=='paste-buffer': (p/'screen').write_text('› [Pasted Content 600 lines]\n? for shortcuts')
elif a[0]=='send-keys':
 if (p/'fail-send').exists(): sys.exit(1)
 (p/'submitted').write_text((p/'buffer').read_text())
"##).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
            let result = bca::platform::command(std::env::current_exe().unwrap())
                .args(["--exact", "taskgoals::tests::welcome_first_prompt_submits_even_when_codex_folds_the_paste", "--nocapture"])
                .env(CHILD, "1").env("BCA_HOME", &cfg.home).env("BCA_TMUX", &fake)
                .env("BCA_SOCKET", "goals-fixture").output().unwrap();
            assert!(result.status.success(), "{}\n{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
            std::fs::remove_dir_all(cfg.home).unwrap();
            return;
        }
        let cfg = Config { home: bca::agent::bca_home(), socket: "goals-fixture".into(), bca_bin: "bca".into(), user_statusline: None };
        let agent = test_agent();
        bca::agent::save(&agent).unwrap();
        let welcome = ">_ OpenAI Codex (v1)\nTo get started, describe a task\n› Ask Codex to do anything\n? for shortcuts";
        std::fs::write(cfg.home.join("screen"), welcome).unwrap();
        let ptys = crate::pty::Ptys::default();
        let tmux = Tmux::from_env();
        let text = share_note("/very/long/task/path.md", &agent.name).repeat(20);
        assert_eq!(deliver(&cfg, &agent, "t-1", &text, &Way::Paste("%1".into()), &tmux, &ptys).unwrap(), DeliveryState::Written);
        assert_eq!(std::fs::read_to_string(cfg.home.join("submitted")).unwrap(), text);
        std::fs::remove_file(cfg.home.join("submitted")).unwrap();
        std::fs::write(cfg.home.join("screen"), format!("{welcome}\n› my draft")).unwrap();
        assert!(deliver(&cfg, &agent, "t-1", "new", &Way::Paste("%1".into()), &tmux, &ptys).is_err());
        std::fs::write(cfg.home.join("screen"), welcome).unwrap();
        let mut changed = agent.clone(); changed.created_at += 1;
        bca::agent::save(&changed).unwrap();
        assert!(deliver(&cfg, &agent, "t-1", "new", &Way::Paste("%1".into()), &tmux, &ptys).is_err());
        assert!(!cfg.home.join("submitted").exists());
        bca::agent::save(&agent).unwrap();
        std::fs::write(cfg.home.join("fail-send"), "").unwrap();
        assert_eq!(deliver(&cfg, &agent, "t-1", "uncertain", &Way::Paste("%1".into()), &tmux, &ptys).unwrap(), DeliveryState::Unknown);

    }

    #[test]
    fn concurrent_goal_changes_keep_rows_and_known_members_without_blocking_input() {
        const CHILD: &str = "BCA_GOAL_CONCURRENCY_TEST";
        if std::env::var_os(CHILD).is_none() {
            let (cfg, _) = fixture("concurrency-env");
            let result = bca::platform::command(std::env::current_exe().unwrap())
                .args(["--exact", "taskgoals::tests::concurrent_goal_changes_keep_rows_and_known_members_without_blocking_input", "--nocapture"])
                .env(CHILD, "1").env("BCA_HOME", &cfg.home).env("CODEX_HOME", cfg.home.join("codex"))
                .output().unwrap();
            assert!(result.status.success(), "{}\n{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
            std::fs::remove_dir_all(cfg.home).unwrap();
            return;
        }
        use std::sync::{Barrier, mpsc};
        use std::time::Duration;
        let (cfg, file) = fixture("parallel");
        let ptys = crate::pty::Ptys::default();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::scope(|threads| {
            let held = GOAL_FILES.lock().unwrap();
            threads.spawn(|| { done_tx.send(save(&cfg, &file, "t-1", "", "# Checklist\n- [ ] one\n- [ ] two\n")).unwrap(); });
            // A file-lock waiter must not hold the pane gate (or any PTY registry lock).
            ptys.serialize_input("%other", || ()).unwrap();
            assert!(done_rx.recv_timeout(Duration::from_millis(30)).is_err());
            drop(held);
            assert!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap().saved);
        });
        let mut agent = test_agent(); agent.status = Status::Idle; agent.session_id = Some("native-test".into());
        let records = [agent];
        let barrier = Barrier::new(3);
        std::thread::scope(|threads| {
            for (index, item) in [(0, "one"), (1, "two")] {
                let barrier = &barrier; let cfg = &cfg; let file = &file; let records = &records; let ptys = &ptys;
                threads.spawn(move || {
                    barrier.wait();
                    assign(cfg, file, "t-1", index, item, "codex-test", records, &Tmux::from_env(), ptys).unwrap();
                });
            }
            barrier.wait();
        });
        let current = read_text(&cfg.home, "t-1").unwrap();
        assert!(current.contains("one @codex-test") && current.contains("two @codex-test"));
        let barrier = Barrier::new(9);
        std::thread::scope(|threads| {
            let mut saves = Vec::new();
            for n in 0..8 {
                let barrier = &barrier; let cfg = &cfg; let file = &file; let expected = &current;
                saves.push(threads.spawn(move || {
                    barrier.wait();
                    save(cfg, file, "t-1", expected, &format!("{expected}note {n}\n")).unwrap().saved
                }));
            }
            barrier.wait();
            assert_eq!(saves.into_iter().map(|s| s.join().unwrap()).filter(|saved| *saved).count(), 1);
        });
        // Background newcomer updates and foreground updates merge the same known.json.
        std::fs::write(cfg.home.join("tasks.json"), serde_json::to_vec(&file).unwrap()).unwrap();
        write_atomic(&known_path(&cfg.home), r#"{"t-1":[]}"#).unwrap();
        let barrier = Barrier::new(9);
        std::thread::scope(|threads| {
            for n in 0..8 {
                let barrier = &barrier; let cfg = &cfg; let records = &records;
                threads.spawn(move || {
                    barrier.wait();
                    if n % 2 == 0 { tell_newcomers(cfg, records).unwrap(); }
                    add_known(&cfg.home, &format!("task-{n}"), &[format!("agent-{n}")]).unwrap();
                });
            }
            barrier.wait();
        });
        let known = read_known(&cfg.home).unwrap();
        assert_eq!(known.len(), 9);
        assert_eq!(known["t-1"], ["codex-test"]);
        assert_eq!(std::fs::read_dir(cfg.home.join("inbox/codex-test")).unwrap()
            .filter_map(Result::ok).filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json")).count(), 3);
        for n in 0..8 { assert_eq!(known[&format!("task-{n}")], [format!("agent-{n}")]); }
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

}
