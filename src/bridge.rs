//! Two commands for those outside BC Agents: `bca status` shows what each conversation is doing, `bca tell` sends
//! one a message. The project manager (the Claude that lives in BC Agents) and assistants that run commands on this
//! Mac, like Grok Bot, work with BC Agents through them.
//! Without BCA_HOME they look at the desktop app (`~/.bca/app`, tmux server `bca-app`), not the old terminal version.

use crate::agent::{self, Res, now_secs, bca_home};
use crate::status::{Status, format_age};
use crate::tmux::Tmux;
use crate::topic::{clean_title, hostname};
use serde::Serialize;
use serde_json::Value;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Row {
    /// The BC Agents internal name (`claude-Workspace-3`); the surest one for `tell`.
    pub name: String,
    pub kind: String,
    /// Display name: the one the user gave, else the conversation's topic, else the internal name.
    pub title: String,
    /// The title the user gave or the pane's topic, without falling back to the internal name: an automatically
    /// named task's sign-offs are listed under it.
    #[serde(skip)]
    pub(crate) member_title: Option<String>,
    pub task: Option<String>,
    pub task_id: Option<String>,
    pub task_title: Option<String>,
    pub status: Status,
    /// When it entered its current status (Unix seconds).
    pub since: u64,
    pub last_message: Option<String>,
    /// What it is waiting on (the question asked, the command to approve, the closing line of its reply); none when
    /// it is not waiting for anyone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    pub cwd: String,
    pub progress: Option<crate::supervision::Progress>,
    pub progress_error: Option<String>,
    /// What its pane's process tree takes (#285); filled by `bca status` only, `null` when it has no live pane.
    #[serde(default)]
    pub memory: Option<crate::memory::Usage>,
    /// Its unsent inbox messages (`inbox::queued`); filled by `bca status` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<crate::inbox::Queued>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_unreadable: bool,
    #[serde(skip)]
    pub pane: Option<String>,
    /// Its pane's process, from the same tmux query as its status.
    #[serde(skip)]
    pub pane_pid: Option<i32>,
}

/// Set when `default_to_app` chose the app's home because BCA_HOME was not set: `bca status` then also shows
/// the terminal workbench's conversations (`terminal_rows`), which `bca new` outside the app starts in `~/.bca`.
static CHOSE_APP_HOME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Points at the desktop app when BCA_HOME is unset. Call only at the start of the single-threaded CLI.
pub fn default_to_app() {
    if std::env::var_os("BCA_HOME").is_none_or(|v| v.is_empty()) {
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".bca/app");
        // SAFETY: the CLI calls this before dispatching a command, while only the main thread exists.
        unsafe {
            std::env::set_var("BCA_HOME", home);
            std::env::set_var("BCA_SOCKET", "bca-app");
        }
        CHOSE_APP_HOME.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// How long `status` waits for the terminal workbench's list: it is extra, and never holds back the app's.
const TERMINAL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(1);

/// The terminal workbench's part of `bca status`: its conversations, and a note when some or all of them could not
/// be listed (so "none" is never said for a list that was not read).
#[derive(Debug, Default)]
pub struct TerminalPart {
    pub rows: Vec<Row>,
    /// Its "Task sign-offs" section (`sign::status_section`), when it has any.
    pub signoffs: Option<String>,
    pub note: Option<String>,
}

/// What `status --terminal-part` reports for its home (internal: the child `terminal_part` runs): its conversations,
/// how many records could not be read, and why the records folder could not be read at all.
#[derive(Debug, Default, Serialize, serde::Deserialize)]
struct TerminalReport {
    rows: Vec<Row>,
    unreadable: usize,
    error: Option<String>,
}

/// What `status --terminal-part` prints: the report and the workbench's sign-offs.
#[derive(Serialize, serde::Deserialize)]
struct TerminalStatus {
    #[serde(flatten)]
    conversations: TerminalReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signoffs: Option<String>,
}

/// `TerminalReport` for this process's home. A missing `agents/` folder is an empty list; any other error reading
/// it is reported, as is each record `agent::list` could not use.
fn terminal_report() -> TerminalReport {
    let dir = bca_home().join("agents");
    match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return TerminalReport::default(),
        Err(e) => return TerminalReport { error: Some(format!("{}: {e}", dir.display())), ..TerminalReport::default() },
        Ok(_) => {}
    }
    let (agents, problems) = agent::list();
    // Measured here, where its tmux server's pane pids are known; the report carries only the figures.
    let rows = status_rows(agents);
    TerminalReport { rows, unreadable: problems.len(), error: None }
}

/// The conversations `bca new` started in the terminal workbench (`~/.bca`, tmux server `bca`), when this run
/// looks at the app's home only because BCA_HOME was unset. Everything about its records is read by this same CLI
/// with that home set (`status --terminal-part`), within `TERMINAL_DEADLINE`, so nothing here switches homes or
/// reads them unbounded; only a missing `agents/` folder is known here, without starting anything.
fn terminal_part() -> TerminalPart {
    if !CHOSE_APP_HOME.load(std::sync::atomic::Ordering::Relaxed) {
        return TerminalPart::default();
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".bca");
    if matches!(home.join("agents").try_exists(), Ok(false)) && matches!(home.join("signoffs").try_exists(), Ok(false)) {
        return TerminalPart::default();
    }
    let failed = |why: String| TerminalPart {
        rows: Vec::new(),
        signoffs: None,
        note: Some(format!("The terminal workbench's conversations could not be listed this time ({why}); run bca ls to see them.")),
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return failed(e.to_string()),
    };
    let mut cmd = crate::platform::command(exe);
    cmd.args(["status", TERMINAL_PART_ARG]).env("BCA_HOME", &home).env("BCA_SOCKET", "bca").stdin(std::process::Stdio::null());
    let limits = crate::subprocess::Limits { timeout: TERMINAL_DEADLINE, max_bytes: 4 * 1024 * 1024, own_group: true };
    let out = match crate::subprocess::run(&mut cmd, &limits) {
        Ok(out) => out,
        Err(e) => return failed(e.to_string()),
    };
    if out.timed_out() {
        return failed(format!("not read within {} s", TERMINAL_DEADLINE.as_secs()));
    }
    if !out.status.is_some_and(|s| s.success()) || out.stdout_truncated {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().next().unwrap_or("").trim().trim_start_matches("bca: ");
        return failed(if first.is_empty() { "it failed".to_string() } else { first.to_string() });
    }
    let TerminalStatus { conversations: report, signoffs } = match serde_json::from_slice::<TerminalStatus>(&out.stdout) {
        Ok(report) => report,
        Err(e) => return failed(e.to_string()),
    };
    if let Some(error) = report.error {
        return failed(error);
    }
    let unreadable = report.unreadable;
    let note = (unreadable > 0).then(|| format!("{unreadable} conversation record(s) in {} could not be read; bca ls says why.", home.join("agents").display()));
    TerminalPart { rows: report.rows, signoffs, note }
}

/// `status`'s internal argument for `terminal_part`'s child.
const TERMINAL_PART_ARG: &str = "--terminal-part";

/// `status_text` for the app's conversations, then the terminal workbench's under their own heading, with its note.
/// With none in the app, only the terminal's part: a newcomer who ran `bca new` sees the conversation they just
/// started, and a terminal list that could not be read is never summed up as "no conversations".
pub fn status_text_with_terminal(app: &[Row], terminal: &TerminalPart, now: u64) -> String {
    status_sections(app, None, terminal, now)
}

/// `status_text_with_terminal`, each home's conversations followed by its task sign-offs.
fn status_sections(app: &[Row], app_signoffs: Option<String>, terminal: &TerminalPart, now: u64) -> String {
    let mut app_text = status_text(app, now);
    if let Some(signs) = &app_signoffs {
        app_text.push_str(&format!("\n\n{signs}"));
    }
    if terminal.rows.is_empty() && terminal.note.is_none() && terminal.signoffs.is_none() {
        return app_text;
    }
    let mut section = "In the terminal workbench (started with bca new; run bca to open it):".to_string();
    if !terminal.rows.is_empty() {
        section.push('\n');
        section.push_str(&status_text(&terminal.rows, now));
    }
    if let Some(note) = &terminal.note {
        section.push_str(&format!("\n  {note}"));
    }
    if let Some(signs) = &terminal.signoffs {
        section.push_str(&format!("\n\n{signs}"));
    }
    if app.is_empty() && app_signoffs.is_none() { section } else { format!("{app_text}\n\n{section}") }
}

/// Keep task identity separate from its display name: two tasks can share a name.
fn apply_tasks(rows: &mut [Row], file: &Value) {
    for t in file["tasks"].as_array().into_iter().flatten() {
        let Some(name) = t["name"].as_str() else { continue };
        let members: Vec<&str> = t["agents"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let automatic = t["auto_name"].as_bool() == Some(true);
        let title = if automatic {
            members.iter().find_map(|member| rows.iter().find(|row| row.name == *member).map(|row| row.title.as_str())).unwrap_or(name)
        } else { name }.to_string();
        for row in rows.iter_mut().filter(|row| members.contains(&row.name.as_str())) {
            // The legacy field still means a user-named task for CLI matching.
            if !automatic { row.task = Some(name.to_string()); }
            row.task_id = t["id"].as_str().map(str::to_string);
            row.task_title = Some(title.clone());
        }
    }
}

pub fn rows() -> Vec<Row> {
    rows_of(agent::list().0, false)
}

/// `rows` as `bca status` reports them: with each conversation's inbox queue and memory.
fn status_rows(agents: Vec<agent::Agent>) -> Vec<Row> {
    let mut rows = rows_of(agents, true);
    add_memory(&mut rows);
    rows
}

/// `rows` for records already read; `include_queue` also reads each one's inbox queue.
fn rows_of(agents: Vec<agent::Agent>, include_queue: bool) -> Vec<Row> {
    if agents.is_empty() {
        return Vec::new();
    }
    let tmux = Tmux::from_env();
    let snapshot = tmux.pane_snapshot(&agents);
    let mut rows: Vec<Row> = agents
        .into_iter()
        .map(|a| {
            let dir = Path::new(&a.cwd).file_name().and_then(|n| n.to_str()).unwrap_or(&a.cwd).to_string();
            let topic = a.pane_id.as_ref().and_then(|p| snapshot.titles.get(p)).and_then(|t| clean_title(t, &dir, hostname()));
            let member_title = a.label.clone().filter(|label| !label.is_empty()).or(topic);
            let mut status = a.effective_status(&snapshot.panes);
            // A fresh Codex session emits SessionStart only after its first prompt. Verify the visible
            // empty welcome composer before allowing that prompt; a live process alone is not readiness.
            if status == Status::Starting && a.kind == agent::Kind::Codex && a.session_id.is_none()
                && let Some(pane) = a.pane_id.as_deref()
                && codex_welcome(&tmux, pane)
            {
                status = Status::Idle;
            }
            let (progress, progress_error) = match crate::supervision::read(&bca_home(), &a) {
                Ok(value) => (value, None), Err(error) => (None, Some(error)),
            };
            let pane_pid = a.pane_id.as_ref().and_then(|p| snapshot.pids.get(p)).copied();
            let queue = if include_queue { crate::inbox::queued(&bca_home(), &a, pane_pid) } else { Ok(None) };
            Row {
                queue_unreadable: queue.is_err(),
                queued: queue.unwrap_or_default(),
                progress, progress_error,
                title: member_title.clone().unwrap_or_else(|| a.name.clone()),
                member_title,
                task: None,
                task_id: None,
                task_title: None,
                status,
                since: a.status_since,
                kind: a.kind.as_str().to_string(),
                last_message: a.last_message.clone(),
                waiting_for: a.waiting_for.clone().filter(|_| status.is_waiting()),
                cwd: a.cwd.clone(),
                memory: None,
                pane_pid,
                pane: a.pane_id.clone(),
                name: a.name,
            }
        })
        .collect();
    if let Ok(text) = std::fs::read_to_string(bca_home().join("tasks.json"))
        && let Ok(file) = serde_json::from_str::<Value>(&text)
    {
        apply_tasks(&mut rows, &file);
    }
    rows
}

/// Whether `pane` shows a Codex conversation nobody has typed in yet, waiting at its empty welcome composer.
pub fn codex_welcome(tmux: &Tmux, pane: &str) -> bool {
    tmux.run(["capture-pane", "-p", "-t", pane]).is_ok_and(|screen| codex_startup_prompt(&screen))
}

fn codex_startup_prompt(screen: &str) -> bool {
    // Codex 0.171 dropped the "To get started, describe a task" line under its header (it draws its logo there),
    // so the header and the empty box with its footer are what a fresh one shows in every version.
    screen.contains(">_ OpenAI Codex (")
        // `»` from the Codex with the "← for agents" footer, `›` before it (see `inbox::composer_line`).
        && screen.lines().any(|line| matches!(line.trim(), "› Ask Codex to do anything" | "» Ask Codex to do anything"))
        && screen.contains("? for shortcuts")
        && !["esc to interrupt", "Do you trust", "Would you like", "Enter to confirm", "› 1."]
            .iter().any(|text| screen.contains(text))
}

const GROUPS: [(Status, &str); 6] = [
    (Status::NeedsApproval, "Needs approval"),
    (Status::NeedsReply, "Needs reply"),
    (Status::Running, "Working"),
    (Status::Starting, "Starting"),
    (Status::Idle, "Idle"),
    (Status::Exited, "Ended"),
];

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max { flat } else { format!("{}…", flat.chars().take(max).collect::<String>()) }
}

/// Grouped by urgency; within a group, the one waiting longest comes first.
pub fn status_text(rows: &[Row], now: u64) -> String {
    if rows.is_empty() {
        return "No conversations in BC Agents.".to_string();
    }
    let mut out = String::new();
    for (status, heading) in GROUPS {
        let mut group: Vec<&Row> = rows.iter().filter(|r| r.status == status).collect();
        if group.is_empty() {
            continue;
        }
        group.sort_by_key(|r| r.since);
        out.push_str(&format!("{heading} ({})\n", group.len()));
        for r in group {
            let task = r.task.as_deref().map(|t| format!("  task \"{t}\"")).unwrap_or_default();
            let memory = r.memory.map(|m| format!("  {}", crate::memory::format_bytes(m.bytes))).unwrap_or_default();
            out.push_str(&format!("  {}{}  {}  {}{memory}  [{}]\n", r.title, task, r.kind, format_age(now.saturating_sub(r.since)), r.name));
            if r.queue_unreadable {
                out.push_str("    Could not read the message queue.\n");
            }
            if let Some(q) = &r.queued
                && now.saturating_sub(q.oldest) > 60
            {
                let age = format_age(now.saturating_sub(q.oldest));
                out.push_str(&format!("    Messages queued: {}. Oldest has waited {age} ({}).\n", q.count, q.reason.description()));
            }
            if let Some(what) = r.waiting_for.as_deref() {
                out.push_str(&format!("    Waiting on: {}\n", one_line(what, 140)));
            }
            if let Some(last) = r.last_message.as_deref().filter(|l| !l.trim().is_empty()) {
                out.push_str(&format!("    Last said: {}\n", one_line(last, 140)));
            }
        }
    }
    out.trim_end().to_string()
}

/// Each live conversation's memory: one `ps` for all of them, none when no conversation has a live pane.
pub fn add_memory(rows: &mut [Row]) {
    if rows.iter().any(|r| r.status != Status::Exited && r.pane_pid.is_some()) {
        apply_memory(rows, &crate::memory::Procs::snapshot());
    }
}

/// Sums each live conversation's pane tree in `procs`. An exited one has none: its old pane may be gone or reused.
fn apply_memory(rows: &mut [Row], procs: &crate::memory::Procs) {
    for r in rows.iter_mut().filter(|r| r.status != Status::Exited) {
        r.memory = r.pane_pid.and_then(|pid| procs.measure(pid));
    }
}

/// An exact internal name wins; otherwise the one conversation whose display or task name contains the words
/// (case-insensitive).
pub fn resolve<'a>(rows: &'a [Row], query: &str) -> Res<&'a Row> {
    if let Some(r) = rows.iter().find(|r| r.name == query) {
        return Ok(r);
    }
    let q = query.to_lowercase();
    let hits: Vec<&Row> = rows
        .iter()
        .filter(|r| r.title.to_lowercase().contains(&q) || r.task.as_deref().is_some_and(|t| t.to_lowercase().contains(&q)))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("No conversation called \"{query}\". bca status lists them all.")),
        many => Err(format!("\"{query}\" matches {} conversations; name one by what is in brackets: {}", many.len(),
            many.iter().map(|r| format!("{}[{}]", r.title, r.name)).collect::<Vec<_>>().join(", "))),
    }
}

/// Only send to a stopped conversation: a working one would be interrupted, and one waiting for approval would take
/// the message as its answer to the approval prompt.
pub fn can_tell(r: &Row) -> Res<()> {
    match r.status {
        Status::Idle | Status::NeedsReply => Ok(()),
        Status::Running => Err(format!("\"{}\" is still working; send when it stops, or it would cut into what it is doing.", r.title)),
        Status::NeedsApproval => Err(format!("\"{}\" is waiting for the user's approval; deal with that first.", r.title)),
        Status::Starting => Err(format!("\"{}\" is still starting; send it later.", r.title)),
        Status::Exited => Err(format!("\"{}\" has ended.", r.title)),
    }
}

pub fn message(from: Option<&str>, text: &str) -> String {
    match from {
        Some(f) => format!("(from {f}) {text}"),
        None => text.to_string(),
    }
}

/// Puts the whole message in the input box with a bracketed paste (so several lines do not submit early), then
/// presses Enter.
pub fn send(tmux: &Tmux, pane: &str, text: &str) -> Res<()> {
    let buffer = format!("bca-tell-{}", pane.trim_start_matches('%'));
    tmux.paste(pane, &buffer, text)?;
    // With Enter too close behind the paste, some input boxes get Enter before they have taken the whole paste.
    std::thread::sleep(std::time::Duration::from_millis(300));
    tmux.run(["send-keys", "-t", pane, "Enter"]).map(|_| ())
}

/// This home's "Task sign-offs" section, or why it could not be read; `None` without sign-offs.
fn signoff_report(rows: &[Row]) -> Option<String> {
    match crate::sign::status_section(&bca_home(), rows) {
        Ok(signs) => (!signs.is_empty()).then_some(signs),
        Err(e) => Some(format!("Sign-offs unavailable: {e}")),
    }
}

pub fn cmd_status(args: &[String]) -> Res<()> {
    let measured = || status_rows(agent::list().0);
    let report = match args.first().map(String::as_str) {
        Some("--json") => serde_json::to_string_pretty(&measured()).map_err(|e| e.to_string())?,
        Some(TERMINAL_PART_ARG) => {
            let conversations = terminal_report();
            let signoffs = signoff_report(&conversations.rows);
            serde_json::to_string(&TerminalStatus { conversations, signoffs }).map_err(|e| e.to_string())?
        }
        None => {
            let rows = measured();
            let text = status_sections(&rows, signoff_report(&rows), &terminal_part(), now_secs());
            // The Mac's memory only when it is tight, so a calm Mac's status stays as short as before.
            let host = crate::memory::Host::read();
            if host.pressure == crate::memory::Pressure::Normal { text } else { format!("{text}\n\n{}", host.summary()) }
        }
        Some(other) => return Err(format!("bca status does not know {other:?}; it takes --json")),
    };
    crate::commands::write_report(|out| writeln!(out, "{report}"))
}

pub fn cmd_tell(args: &[String]) -> Res<()> {
    let mut from = None;
    let mut queued = false;
    let mut id = None;
    let mut expires_at = None;
    let mut stop_file = None;
    let mut rest = Vec::new();
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--queue" {
            queued = true;
        } else if a == "--stop-file" {
            stop_file = Some(std::path::PathBuf::from(iter.next().ok_or("--stop-file requires a path")?));
        } else if a == "--expires-at" {
            expires_at = Some(iter.next().ok_or("--expires-at requires Unix seconds")?.parse::<u64>().map_err(|_| "invalid --expires-at")?);
        } else if a == "--id" {
            id = Some(iter.next().ok_or("--id needs a message id")?.clone());
        } else if a == "--from" {
            from = Some(iter.next().ok_or("--from needs a name")?.clone());
        } else {
            rest.push(a.clone());
        }
    }
    let (Some(target), true) = (rest.first(), rest.len() > 1) else {
        return Err("usage: bca tell <conversation name or words from its topic> [--from who] <message>".to_string());
    };
    let text = rest[1..].join(" ");
    let rows = rows();
    let row = resolve(&rows, target)?;
    if queued {
        let mut agent = agent::load(&row.name)?.ok_or("conversation disappeared")?;
        agent.status = row.status;
        let id = id.unwrap_or_else(|| format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
        let input = crate::inbox::enqueue(&bca_home(), &agent, &id, &message(from.as_deref(), &text), expires_at, stop_file.as_deref())?;
        return print_input_receipt(&input);
    }
    if id.is_some() || expires_at.is_some() || stop_file.is_some() { return Err("--id, --expires-at and --stop-file require --queue".into()); }
    let has_session = agent::load(&row.name)?.is_some_and(|a| a.session_id.as_deref().is_some_and(|s| !s.is_empty()));
    if matches!(row.kind.as_str(), "claude" | "codex") && has_session {
        // Through the queue: it waits for an empty input box and checks the text before pressing Enter.
        // A Codex that has never been prompted has no session to check receipts against; it keeps the direct send.
        let input = enqueue_to(row, &message(from.as_deref(), &text))?;
        println!("{}", delivery_report(row, &await_delivery(&input, 20)));
        return Ok(());
    }
    can_tell(row)?;
    let pane = row.pane.as_deref().ok_or_else(|| format!("\"{}\" has no terminal pane", row.title))?;
    send(&Tmux::from_env(), pane, &message(from.as_deref(), &text))?;
    println!("Sent to \"{}\" [{}]", row.title, row.name);
    Ok(())
}

fn new_id(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{prefix}-{}-{nanos}", std::process::id())
}

fn enqueue_to(row: &Row, text: &str) -> Res<crate::inbox::Input> {
    let mut agent = agent::load(&row.name)?.ok_or("conversation disappeared")?;
    agent.status = row.status;
    crate::inbox::enqueue(&bca_home(), &agent, &new_id("tell"), text, None, None)
}

/// The desktop app sends queued messages; wait a little for it so the sender learns whether it went in.
fn await_delivery(input: &crate::inbox::Input, seconds: u64) -> crate::inbox::Input {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    let mut last = input.clone();
    while std::time::Instant::now() < end {
        match crate::inbox::receipt(&bca_home(), &input.agent, &input.id) {
            Ok(now) if now.phase != crate::inbox::Phase::Queued && now.phase != crate::inbox::Phase::Delivering => return now,
            Ok(now) => last = now,
            Err(_) => break,
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    last
}

fn delivery_report(row: &Row, input: &crate::inbox::Input) -> String {
    use crate::inbox::Phase;
    let who = format!("\"{}\" [{}]", row.title, row.name);
    match input.phase {
        Phase::Written | Phase::Received => format!("Delivered to {who}"),
        Phase::Queued | Phase::Delivering => format!("Queued; it goes into {who} when its input box is free and the BC Agents app is open (id {}, check with bca inbox {} {})", input.id, input.agent, input.id),
        Phase::Cancelled => format!("Not delivered to {who}: {}", input.reason.as_deref().unwrap_or("cancelled")),
        Phase::Unknown => format!("Not sure it reached {who}: {}. Look at that conversation before sending again", input.reason.as_deref().unwrap_or("delivery was interrupted")),
    }
}

#[derive(Serialize, serde::Deserialize)]
struct Ask {
    id: String,
    /// The asking conversation, when the question came from inside BC Agents.
    asker: Option<String>,
    asker_title: String,
    target_title: String,
    /// The start of the question, so a late answer says what it answers.
    #[serde(default)]
    question: String,
    /// The `bca ask` process that asked. Kept for reading by hand; whether it still waits is told by its lock
    /// on `<id>.wait`, not by this PID, which the system can give to another process.
    pid: u32,
}

fn asks_dir() -> Res<std::path::PathBuf> {
    let dir = bca_home().join("asks");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::platform::set_mode(&dir, 0o700).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn ask_files(id: &str) -> Res<(std::path::PathBuf, std::path::PathBuf)> {
    if !id.starts_with("ask-") || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Err(format!("Not a question id: {id}"));
    }
    let dir = asks_dir()?;
    Ok((dir.join(format!("{id}.json")), dir.join(format!("{id}.reply"))))
}

fn self_command() -> String {
    std::env::current_exe().ok().and_then(|p| p.to_str().map(crate::launch::sh_quote)).unwrap_or_else(|| "bca".into())
}

fn question_text(asker_title: &str, id: &str, question: &str) -> String {
    format!("({asker_title} asks you, id {id}) {question}\n\nWhen you have the answer, run {} reply {id} \"your answer\"; it goes straight back to the one who asked.", self_command())
}

/// `bca ask`: put a question to another conversation and wait for its `bca reply`.
pub fn cmd_ask(args: &[String]) -> Res<()> {
    let mut wait = 100u64;
    let mut rest = Vec::new();
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--wait" {
            wait = iter.next().and_then(|v| v.parse().ok()).ok_or("--wait needs seconds")?;
        } else {
            rest.push(a.clone());
        }
    }
    let (Some(target), true) = (rest.first(), rest.len() > 1) else {
        return Err("usage: bca ask <conversation> [--wait seconds] <question>".into());
    };
    let question = rest[1..].join(" ");
    let rows = rows();
    let row = resolve(&rows, target)?;
    let asker = std::env::var("BCA_ID").ok().filter(|n| !n.is_empty());
    if asker.as_deref() == Some(row.name.as_str()) {
        return Err("cannot ask yourself".into());
    }
    let asker_title = asker.as_deref()
        .map(|n| rows.iter().find(|r| r.name == n && r.title != n).map_or(n.to_string(), |r| format!("{n} ({})", r.title)))
        .unwrap_or_else(|| "a program outside BC Agents".into());
    let id = new_id("ask");
    let (record, reply) = ask_files(&id)?;
    // Held until this process ends: while it is held, `bca reply` knows someone may still take the answer.
    let waiting = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(reply.with_extension("wait"))
        .map_err(|e| e.to_string())?;
    waiting.lock().map_err(|e| e.to_string())?;
    let ask = Ask { id: id.clone(), asker, asker_title: asker_title.clone(), target_title: row.title.clone(),
        question: question.chars().take(80).collect(), pid: std::process::id() };
    crate::app_session::write_atomic(&record, &serde_json::to_string(&ask).map_err(|e| e.to_string())?)?;
    let input = enqueue_to(row, &question_text(&asker_title, &id, &question))?;
    let sent = await_delivery(&input, wait.min(20));
    if matches!(sent.phase, crate::inbox::Phase::Cancelled | crate::inbox::Phase::Unknown) {
        println!("{}", delivery_report(row, &sent));
        return Ok(());
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(wait);
    loop {
        // Checked once more after the deadline, still under the lock: a reply is either claimed here (marked
        // `.got`) or, once the lock is released, handed on by `bca reply`; never neither, never both.
        if let Ok(answer) = std::fs::read_to_string(&reply) {
            if let Err(e) = std::fs::write(reply.with_extension("got"), "") {
                // Not claimed: `bca reply` hands it on once the lock is released.
                drop(waiting);
                return Err(e.to_string());
            }
            // Released before printing, so a reader slow to drain this output never holds up `bca reply`.
            drop(waiting);
            let text = format!("\"{}\" replied:\n{answer}", row.title);
            let mut out = std::io::stdout().lock();
            let printed = writeln!(out, "{text}").and_then(|()| out.flush());
            drop(out);
            return printed.or_else(|e| hand_on_unprinted(&ask, &answer, &reply, e));
        }
        if std::time::Instant::now() >= end { break; }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    drop(waiting);
    if ask.asker.is_some() {
        println!("\"{}\" has not answered yet (id {id}). Its answer will come into this conversation by itself; no need to wait.", row.title);
    } else {
        println!("\"{}\" has not answered yet (id {id}). The answer will be saved in {}", row.title, reply.display());
    }
    Ok(())
}

/// What a late answer says in the asking conversation. An answer too long for the queue is already saved whole in
/// the reply file, so the message points there instead.
fn late_answer(ask: &Ask, answer: &str, reply: &Path) -> String {
    let full = format!("({} answers your question \"{}\") {answer}", ask.target_title, ask.question);
    if full.len() <= crate::inbox::MAX_TEXT { return full; }
    format!("({} answers your question \"{}\") The answer is long; the full text is in {}. Read it first.", ask.target_title, ask.question, reply.display())
}

/// The asker claimed the answer but could not print it (its output was closed): `bca reply` already counts it
/// as taken, so the asker itself queues it into its conversation, as a late answer would be; outside BC Agents it
/// stays saved in the reply file.
fn hand_on_unprinted(ask: &Ask, answer: &str, reply: &Path, error: std::io::Error) -> Res<()> {
    let saved = format!("Could not print the answer ({error}); it is saved in {}", reply.display());
    let Some(asker) = ask.asker.as_deref() else { return Err(saved) };
    let rows = rows();
    let row = rows.iter().find(|r| r.name == asker).ok_or_else(|| saved.clone())?;
    let input = enqueue_to(row, &late_answer(ask, answer, reply)).map_err(|e| format!("{saved}; {e}"))?;
    Err(format!("Could not print the answer ({error}); it is queued into this conversation (id {})", input.id))
}

/// Put the answer in place whole: written to a temp file, then linked in, so a reader never sees half of it and
/// only the first answer wins.
fn write_reply(id: &str, reply: &Path, answer: &str) -> Res<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = reply.with_file_name(format!(".{id}.{}.{seq}.reply.tmp", std::process::id()));
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
        .and_then(|mut file| file.write_all(answer.as_bytes()));
    let linked = written.and_then(|()| std::fs::hard_link(&tmp, reply));
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!("Question {id} was already answered")),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether the asking `bca ask` took the answer. Waits for it to finish its current look (it holds the lock
/// while it looks, never while it prints), so an answer that lands right at its deadline is decided one way or
/// the other. Once it has claimed the answer, getting it to the asker (printed, or queued) is the asker's job. A dead or
/// reused PID cannot fool this: the lock goes away with the process that held it.
fn asker_took(reply: &Path) -> Res<bool> {
    match std::fs::OpenOptions::new().write(true).open(reply.with_extension("wait")) {
        Ok(file) => { file.lock().map_err(|e| e.to_string())?; }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok(reply.with_extension("got").exists())
}

/// `bca reply`: answer a `bca ask`. A waiting asker gets it at once; otherwise it is queued to the asker.
pub fn cmd_reply(args: &[String]) -> Res<()> {
    let (Some(id), true) = (args.first(), args.len() > 1) else {
        return Err("usage: bca reply <question id> <answer>".into());
    };
    let answer = args[1..].join(" ");
    if answer.trim().is_empty() { return Err("the answer is empty".into()); }
    let (record, reply) = ask_files(id)?;
    let ask: Ask = serde_json::from_str(&std::fs::read_to_string(&record).map_err(|_| format!("No question with id {id}"))?)
        .map_err(|e| e.to_string())?;
    write_reply(id, &reply, &answer)?;
    if asker_took(&reply)? {
        println!("Answered {} (it is waiting)", ask.asker_title);
        return Ok(());
    }
    let Some(asker) = ask.asker.as_deref() else {
        println!("Answer saved; the program that asked is no longer waiting");
        return Ok(());
    };
    let rows = rows();
    let row = rows.iter().find(|r| r.name == asker).ok_or_else(|| format!("The conversation that asked, {asker}, is gone; the answer is saved in {}", reply.display()))?;
    let input = enqueue_to(row, &late_answer(&ask, &answer, &reply))?;
    println!("{}", delivery_report(row, &await_delivery(&input, 20)));
    Ok(())
}

/// `bca read`: the last lines another conversation shows, so an agent never has to open it on screen.
pub fn cmd_read(args: &[String]) -> Res<()> {
    let (Some(target), true) = (args.first(), args.len() <= 2) else {
        return Err("usage: bca read <conversation> [lines]".into());
    };
    let lines: u32 = match args.get(1) { Some(n) => n.parse().map_err(|_| "lines must be a number")?, None => 80 };
    let rows = rows();
    let row = resolve(&rows, target)?;
    let pane = row.pane.as_deref().ok_or_else(|| format!("\"{}\" has no terminal pane", row.title))?;
    let start = format!("-{}", lines.clamp(1, 2000));
    let screen = Tmux::from_env().run(["capture-pane", "-J", "-p", "-S", &start, "-t", pane])?;
    println!("\"{}\" [{}] {}\n{}", row.title, row.name, row.status.label(), screen.trim_end());
    Ok(())
}

fn print_input_receipt(input: &crate::inbox::Input) -> Res<()> {
    println!("{}", serde_json::json!({"id": input.id, "agent": input.agent, "phase": input.phase, "reason": input.reason}));
    Ok(())
}

pub fn cmd_inbox(args: &[String]) -> Res<()> {
    if args.len() == 1 {
        let rows = crate::inbox::recent(&bca_home(), &args[0])?;
        println!("{}", serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?);
        return Ok(());
    }
    if !(args.len() == 2 || args.len() == 3 && args[2] == "--cancel") {
        return Err("usage: bca inbox <exact conversation name> [message id] [--cancel]".into());
    }
    let input = if args.len() == 3 { crate::inbox::cancel(&bca_home(), &args[0], &args[1])? }
        else { crate::inbox::receipt(&bca_home(), &args[0], &args[1])? };
    print_input_receipt(&input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_codex_welcome_is_recognized_with_either_prompt_mark() {
        let welcome = |mark: &str| format!(">_ OpenAI Codex (v0.200.0)\n\nTo get started, describe a task or try one of these commands:\n\n{mark} Ask Codex to do anything\n\n  ? for shortcuts");
        assert!(codex_startup_prompt(&welcome("›")));
        assert!(codex_startup_prompt(&welcome("»")));
        assert!(!codex_startup_prompt(&welcome("»").replace("Ask Codex to do anything", "half-typed")));
        assert!(!codex_startup_prompt(&format!("{}\nDo you trust the files in this folder?", welcome("»"))));
        // Codex 0.171: no "To get started" line, its logo in its place, and only the shortcuts hint below the box.
        let logo = ">_ OpenAI Codex (v0.171.0-alpha.13.2)\n   ~/Desktop/Workspace/nalu-dev\n\n        ⣀⣤⣤⣤⣀⣀\n     ⣠⣶⣿⣿⣿⣿⣿⣿\n\n› Ask Codex to do anything\n  ? for shortcuts";
        assert!(codex_startup_prompt(logo));
        assert!(!codex_startup_prompt(&logo.replace("Ask Codex to do anything", "half-typed")));
        assert!(!codex_startup_prompt(&format!("{logo}\nesc to interrupt")));
    }

    fn row(name: &str, title: &str, task: Option<&str>, status: Status, since: u64, last: Option<&str>) -> Row {
        Row {
            name: name.into(),
            kind: "claude".into(),
            title: title.into(),
            member_title: Some(title.into()),
            task: task.map(Into::into),
            task_id: None,
            task_title: None,
            progress: None,
            progress_error: None,
            status,
            since,
            last_message: last.map(Into::into),
            waiting_for: None,
            cwd: "/w".into(),
            queued: None, queue_unreadable: false, memory: None,
            pane: Some("%1".into()),
            pane_pid: Some(1),
        }
    }

    #[test]
    fn task_identity_and_automatic_titles_survive_the_remote_list() {
        let mut rows = [
            row("a", "Auto topic", None, Status::NeedsReply, 1, None),
            row("b", "Second agent", None, Status::Running, 2, None),
            row("c", "Another topic", None, Status::Idle, 3, None),
            row("loose", "Standalone session", None, Status::Idle, 4, None),
        ];
        apply_tasks(&mut rows, &serde_json::json!({"tasks": [
            {"id": "t1", "name": "Auto task", "auto_name": true, "agents": ["missing", "a", "b"]},
            {"id": "t2", "name": "Auto topic", "auto_name": false, "agents": ["c"]},
        ]}));
        let json = serde_json::to_value(&rows).unwrap();
        assert_eq!(json[0]["task_id"], "t1");
        assert_eq!(json[1]["task_id"], "t1");
        assert_eq!(json[0]["task_title"], "Auto topic");
        assert_eq!(json[1]["task_title"], "Auto topic");
        assert!(json[0]["task"].is_null());
        assert_eq!(json[2]["task_id"], "t2");
        assert_eq!(json[2]["task"], "Auto topic");
        assert!(json[3]["task_id"].is_null());
    }

    #[test]
    fn queue_warning_starts_after_a_minute_and_works_in_the_terminal_section() {
        let mut worker = row("a", "a", None, Status::Idle, 1, None);
        worker.queued = Some(crate::inbox::Queued { count: 2, oldest: 100, reason: crate::inbox::QueueWait::Approval });
        let terminal = TerminalPart { rows: vec![worker], ..TerminalPart::default() };
        assert!(!status_text_with_terminal(&[], &terminal, 160).contains("queued"));
        let text = status_text_with_terminal(&[], &terminal, 161);
        assert!(text.contains("Messages queued: 2. Oldest has waited"), "{text}");
        assert!(text.contains("the conversation needs approval"), "{text}");
        assert!(!status_text_with_terminal(&[], &terminal, 99).contains("queued"));
        let unreadable = Row { queue_unreadable: true, ..row("b", "b", None, Status::Idle, 1, None) };
        assert!(status_text(&[unreadable], 2).contains("Could not read the message queue."));
    }

    #[test]
    fn status_groups_by_urgency_oldest_first() {
        let rows = [
            row("c-1", "Photo cloud sync", Some("game"), Status::Running, 900, None),
            row("c-2", "Stocks", None, Status::NeedsReply, 500, Some("Done reading,\nthe verdict is  down")),
            Row { waiting_for: Some("Bash: npm publish".into()), ..row("c-3", "Kimi setup", None, Status::NeedsApproval, 990, None) },
            row("c-4", "Old one", None, Status::NeedsReply, 100, None),
        ];
        let text = status_text(&rows, 1000);
        let order: Vec<&str> = ["Needs approval (1)", "Kimi setup", "Waiting on: Bash: npm publish", "Needs reply (2)", "Old one", "Stocks",
            "Last said: Done reading, the verdict is down", "Working (1)", "Photo cloud sync  task \"game\""]
            .into_iter()
            .collect();
        let mut at = 0;
        for want in order {
            let found = text[at..].find(want).unwrap_or_else(|| panic!("{want:?} not after {at} in\n{text}"));
            at += found;
        }
    }

    #[test]
    fn status_shows_each_live_conversation_s_memory() {
        let mut rows = [
            Row { pane_pid: Some(10), ..row("c-1", "Big one", None, Status::NeedsReply, 900, None) },
            Row { pane_pid: Some(20), ..row("c-2", "Gone", None, Status::Exited, 500, None) },
            Row { pane_pid: Some(30), ..row("c-3", "Unmeasured", None, Status::Running, 990, None) },
        ];
        // The agent (10) with an MCP server (11) and a browser under it (12); 20 is another, 30 is gone.
        let procs = crate::memory::Procs::parse("10 1 1048576 0.0\n11 10 524288 0.5\n12 11 0 0.5\n20 1 9 0.0\n");
        apply_memory(&mut rows, &procs);
        let m = rows[0].memory.unwrap();
        assert_eq!(m.processes, 3);
        // On macOS the footprint replaces RSS for processes it can read; these pids are not this test's.
        assert!(m.bytes > 0, "{m:?}");
        assert_eq!(rows[1].memory, None, "an exited conversation's old pane may be someone else's now");
        assert_eq!(rows[2].memory, None);
        rows[0].memory = Some(crate::memory::Usage { bytes: 1536 << 20, processes: 3, cpu: 1.0 });
        let text = status_text(&rows, 1000);
        assert!(text.contains("Big one  claude  1m  1.5 GB  [c-1]"), "{text}");
        assert!(text.contains("Unmeasured  claude  just now  [c-3]"), "{text}");
        let json = serde_json::to_value(&rows).unwrap();
        assert_eq!(json[0]["memory"]["bytes"], 1536u64 << 20);
        assert_eq!(json[0]["memory"]["processes"], 3);
        assert!(json[1]["memory"].is_null());
        assert!(json[0].get("pane_pid").is_none());
        assert_eq!(json[0]["name"], "c-1", "existing keys stay");
    }

    #[test]
    fn the_terminal_workbench_s_memory_comes_through_its_report() {
        let usage = crate::memory::Usage { bytes: 600 << 20, processes: 2, cpu: 0.0 };
        let report = TerminalReport { rows: vec![Row { memory: Some(usage), ..row("t-1", "In the terminal", None, Status::NeedsReply, 900, None) }], unreadable: 0, error: None };
        let back: TerminalReport = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(back.rows[0].memory, Some(usage));
        // A report without the field (an older CLI) still reads, with no figure.
        let older: Row = serde_json::from_value({
            let mut v = serde_json::to_value(&back.rows[0]).unwrap();
            v.as_object_mut().unwrap().remove("memory");
            v
        }).unwrap();
        assert_eq!(older.memory, None);
        let text = status_text_with_terminal(&[], &TerminalPart { rows: back.rows, ..Default::default() }, 1000);
        assert!(text.contains("In the terminal  claude  1m  600 MB  [t-1]"), "{text}");
    }

    #[test]
    fn resolve_by_exact_name_then_unique_words() {
        let rows = [
            row("claude-W", "Photo cloud sync", None, Status::Idle, 0, None),
            row("claude-W-2", "Stock crash", Some("operations"), Status::Idle, 0, None),
            row("codex-W", "Stock daily", None, Status::Idle, 0, None),
        ];
        assert_eq!(resolve(&rows, "claude-W").unwrap().name, "claude-W");
        assert_eq!(resolve(&rows, "photo").unwrap().name, "claude-W");
        assert_eq!(resolve(&rows, "operations").unwrap().name, "claude-W-2");
        let many = resolve(&rows, "stock").unwrap_err();
        assert!(many.contains("matches 2 conversations") && many.contains("[claude-W-2]") && many.contains("[codex-W]"), "{many}");
        assert!(resolve(&rows, "nothing").is_err());
    }

    #[test]
    fn only_stopped_conversations_take_a_message() {
        for s in [Status::Idle, Status::NeedsReply] {
            assert!(can_tell(&row("a", "a", None, s, 0, None)).is_ok());
        }
        for s in [Status::Running, Status::NeedsApproval, Status::Starting, Status::Exited] {
            assert!(can_tell(&row("a", "a", None, s, 0, None)).is_err(), "{s:?}");
        }
    }

    #[test]
    fn a_relayed_message_says_who_sent_it() {
        assert_eq!(message(Some("project manager"), "carry on with the sync"), "(from project manager) carry on with the sync");
        assert_eq!(message(None, "carry on"), "carry on");
    }

    #[test]
    fn status_shows_the_terminal_workbench_s_conversations_under_their_own_heading() {
        let app = [row("claude-app", "In the app", None, Status::Idle, 900, None)];
        let part = |rows: &[Row], note: Option<&str>| TerminalPart { rows: rows.to_vec(), note: note.map(Into::into), ..Default::default() };
        let terminal = [row("codex-x", "In the terminal", None, Status::Starting, 990, None)];
        assert_eq!(status_text_with_terminal(&app, &part(&[], None), 1000), status_text(&app, 1000));
        let only = status_text_with_terminal(&[], &part(&terminal, None), 1000);
        assert!(only.starts_with("In the terminal workbench") && only.contains("[codex-x]") && !only.contains("No conversations"), "{only}");
        let both = status_text_with_terminal(&app, &part(&terminal, None), 1000);
        let (first, second) = both.split_once("\n\nIn the terminal workbench").expect(&both);
        assert!(first.contains("[claude-app]") && !first.contains("codex-x"), "{both}");
        assert!(second.contains("[codex-x]"), "{both}");
        // A list that could not be read is said so, never shown as "no conversations" alone.
        let unread = status_text_with_terminal(&[], &part(&[], Some("not listed")), 1000);
        assert!(unread.starts_with("In the terminal workbench") && unread.ends_with("\n  not listed") && !unread.contains("No conversations"), "{unread}");
        let unread = status_text_with_terminal(&app, &part(&[], Some("not listed")), 1000);
        assert!(unread.starts_with(&status_text(&app, 1000)) && unread.ends_with("\n  not listed"), "{unread}");
        let partial = status_text_with_terminal(&[], &part(&terminal, Some("1 unreadable")), 1000);
        assert!(partial.contains("[codex-x]") && partial.ends_with("1 unreadable"), "{partial}");
        let parsed: Vec<Row> = serde_json::from_str(&serde_json::to_string(&terminal).unwrap()).unwrap();
        assert_eq!(parsed[0].name, "codex-x", "status --json reads back as rows");
    }

    #[test]
    fn status_shows_each_home_s_sign_offs_even_without_live_conversations() {
        let app_signs = Some("Task sign-offs\nApp game (t-1) · signed off".to_string());
        let terminal = TerminalPart { signoffs: Some("Task sign-offs\nTerminal game (t-1) · signed off".into()), ..Default::default() };
        let both = status_sections(&[], app_signs.clone(), &terminal, 1000);
        let (app, workbench) = both.split_once("\n\nIn the terminal workbench").expect(&both);
        assert!(app.ends_with("App game (t-1) · signed off") && workbench.ends_with("Terminal game (t-1) · signed off"), "{both}");
        let only_terminal = status_sections(&[], None, &terminal, 1000);
        assert!(only_terminal.starts_with("In the terminal workbench") && only_terminal.contains("Terminal game"), "{only_terminal}");
        assert_eq!(status_sections(&[], app_signs, &TerminalPart::default(), 1000), format!("{}\n\nTask sign-offs\nApp game (t-1) · signed off", status_text(&[], 1000)));
        // The child's report carries the workbench's sign-offs next to its conversations.
        let report = TerminalStatus { conversations: TerminalReport::default(), signoffs: Some("Task sign-offs".into()) };
        let back: TerminalStatus = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(back.signoffs.as_deref(), Some("Task sign-offs"));
        assert!(serde_json::from_str::<TerminalStatus>(r#"{"rows":[],"unreadable":0,"error":null}"#).unwrap().signoffs.is_none());
    }
}
