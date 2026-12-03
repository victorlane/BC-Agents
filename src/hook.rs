//! `bca hook <kind> <event>`: the agents' hook callback. Always exits 0 and never writes to stderr.
//! Stdout stays silent by default; a new conversation's first start can get the guide's entry point once.

use crate::agent::{self, Agent, Res, now_secs};
use crate::status::{Status, asks_user, next_status};
use crate::tmux::{find_tmux_bin, run_command};
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::process::Stdio;

const LAST_MESSAGE_CHARS: usize = 300;
const WAITING_FOR_CHARS: usize = 200;

/// The fields of the hook's JSON that are used.
#[derive(Debug, Default, PartialEq)]
pub struct HookInput {
    pub tool_name: Option<String>,
    pub session_id: Option<String>,
    /// Why a session starts: Claude says `startup`, `resume`, `clear` or `compact`.
    pub source: Option<String>,
    pub last_message: Option<String>,
    pub prompt: Option<String>,
    /// What the tool call is about: the question it asks the user, else its command or the file it touches.
    pub tool_detail: Option<String>,
    /// The event came from a sub-agent's tool (Claude marks those with `agent_id`), not from the agent itself.
    /// Kimi Code sends `agent_id: "main"` for the agent itself.
    pub from_sub_agent: bool,
    /// That sub-agent's `agent_id`, to tell whose approval a later event answers.
    pub sub_agent: Option<String>,
    /// What the tool call touches, in full (command, path, URL or question): tells two calls of one tool apart.
    pub call: Option<String>,
    /// Antigravity can emit Stop while its background tasks are still running.
    pub background_work: bool,
    /// The folder the thread works in.
    pub cwd: Option<String>,
}

pub fn parse_input(raw: &str) -> HookInput {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return HookInput::default();
    };
    let field = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    HookInput {
        tool_name: field("tool_name").or_else(|| v["toolCall"]["name"].as_str().map(str::to_string)),
        session_id: field("session_id").or_else(|| field("conversationId")),
        source: field("source"),
        last_message: field("last_assistant_message"),
        prompt: field("prompt"),
        tool_detail: tool_detail(&v["tool_input"]),
        from_sub_agent: field("agent_id").is_some_and(|id| id != "main"),
        sub_agent: field("agent_id").filter(|id| id != "main"),
        call: call_detail(&v["tool_input"]),
        background_work: v.get("fullyIdle").and_then(Value::as_bool) == Some(false),
        cwd: field("cwd"),
    }
}

/// Codex runs background threads of its own (memory consolidation in `~/.codex/memories`) in the same process, so
/// their hooks carry the conversation's BCA_ID. A Codex thread keeps the folder it started in, so another folder
/// means another thread; its events must not replace the conversation's session or mark it exited.
pub fn foreign_thread(kind: &str, agent_cwd: &str, input: &HookInput) -> bool {
    let Some(cwd) = input.cwd.as_deref() else { return false };
    let same = |a: &str, b: &str| a == b || matches!((crate::platform::canonicalize(a), crate::platform::canonicalize(b)), (Ok(x), Ok(y)) if x == y);
    kind == "codex" && !agent_cwd.is_empty() && !same(cwd, agent_cwd)
}

/// Kinds whose hooks only ever touch a record of their own kind.
const OWN_RECORDS_ONLY: [&str; 5] = ["antigravity", "stepfun", "qwen", "opencode", "pi"];

/// An agy, StepFun, Qwen, opencode or Pi process started by another kind's agent (from its shell tool) inherits that
/// agent's BCA_ID; its events must not overwrite the parent's conversation ID or status. Qwen also ignores its
/// sub-agents.
pub fn foreign_caller(kind: &str, agent: &Agent, input: &HookInput) -> bool {
    (OWN_RECORDS_ONLY.contains(&kind) && agent.kind.as_str() != kind) || (kind == "qwen" && input.from_sub_agent)
}

/// What a tool call touches, in full: its command, the file, URL or pattern, else the question it asks.
fn call_detail(input: &Value) -> Option<String> {
    let text = if let Some(words) = input["command"].as_array() {
        words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
    } else {
        ["command", "file_path", "notebook_path", "path", "url", "pattern", "query", "question"]
            .iter()
            .find_map(|key| input[*key].as_str())
            .or_else(|| input["questions"][0]["question"].as_str())?
            .trim()
            .to_string()
    };
    (!text.is_empty()).then_some(text)
}

/// The pending approval, as `Agent::approval` keeps it: who asked (a sub-agent's id, empty for the agent itself),
/// the tool, and what the call touches.
pub fn approval_key(input: &HookInput) -> String {
    let part = |value: Option<&str>| value.unwrap_or_default().replace('\u{1f}', " ");
    [part(input.sub_agent.as_deref()), part(input.tool_name.as_deref()), part(input.call.as_deref())].join("\u{1f}")
}

/// How an event from the agent or one of its sub-agents relates to the approval it waits for (`key`).
#[derive(Debug, PartialEq)]
enum Answer {
    /// That call went ahead (or was answered): the approval is over.
    Answered,
    /// Whoever asked started another call: the approval was settled without a result, e.g. the approved command failed.
    MovedOn,
    /// Someone else's call, or a parallel one: the approval still waits.
    Unrelated,
}

fn answers(key: &str, event: &str, input: &HookInput) -> Answer {
    let mut parts = key.splitn(3, '\u{1f}');
    let (owner, tool, call) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let from = input.sub_agent.as_deref().unwrap_or_default();
    let same_call = input.tool_name.as_deref().unwrap_or_default() == tool
        && (call.is_empty() || input.call.as_deref().is_none_or(|c| c == call));
    if from != owner {
        // The agent getting a sub-agent's (Task/Agent tool) result back means that sub-agent has finished.
        let sub_agent_done = !owner.is_empty() && from.is_empty() && event == "PostToolUse"
            && matches!(input.tool_name.as_deref(), Some("Task" | "Agent"));
        return if sub_agent_done { Answer::Answered } else { Answer::Unrelated };
    }
    match event {
        // Kimi and opencode say so outright, without naming the call.
        "PermissionResult" => Answer::Answered,
        "PostToolUse" if same_call => Answer::Answered,
        "PreToolUse" if !same_call => Answer::MovedOn,
        _ => Answer::Unrelated,
    }
}

fn tool_detail(input: &Value) -> Option<String> {
    let questions = input["questions"].as_array().map_or(0, Vec::len);
    let text = if let Some(question) = input["questions"][0]["question"].as_str().or_else(|| input["question"].as_str()) {
        if questions > 1 { format!("{questions} questions: {}", question.trim()) } else { question.trim().to_string() }
    } else if let Some(command) = input["command"].as_str() {
        command.trim().lines().next().unwrap_or_default().trim().to_string()
    } else if let Some(words) = input["command"].as_array() {
        words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
    } else if let Some(url) = input["url"].as_str() {
        url.trim().to_string()
    } else {
        let path = input["file_path"].as_str()?;
        std::path::Path::new(path).file_name()?.to_str()?.to_string()
    };
    (!text.is_empty()).then(|| text.chars().take(WAITING_FOR_CHARS).collect())
}

/// A line that points at something instead of saying something: a Codex directive (`::codex-file-citation{…}`), a
/// lone link, URL or path, or the label above such a list ("Sources:"). Replies often end on these; what the agent
/// wants is said before them.
fn points_elsewhere(line: &str) -> bool {
    let lone = !line.contains(char::is_whitespace);
    let directive = line.starts_with(':') && line.ends_with('}') && line.trim_start_matches(':').starts_with(|c: char| c.is_ascii_alphabetic());
    let link = line.starts_with('[') && line.ends_with(')') && line.matches("](").count() == 1;
    let address = lone && ["http://", "https://", "/", "~/"].iter().any(|start| line.starts_with(start));
    directive || link || address || line.ends_with(':')
}

/// The reply's last line that says something, without its Markdown marks: where an agent says what it wants next.
/// Commands and output inside code fences are not it. A long line keeps its end, since that is where the question is.
fn closing_line(message: &str) -> Option<String> {
    let mut fenced = false;
    let prose: Vec<&str> = message
        .lines()
        .filter(|line| {
            let fence = line.trim_start().starts_with("```");
            fenced ^= fence;
            !fence && !fenced
        })
        .collect();
    prose.into_iter().rev().find_map(|line| {
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '>' | '#' | '-' | '*' | '+'));
        let numbered = line.trim_start_matches(|c: char| c.is_ascii_digit());
        let line = match numbered.strip_prefix(['.', ')']) {
            Some(rest) if numbered.len() < line.len() && rest.starts_with(char::is_whitespace) => rest,
            _ => line,
        };
        let plain = line.replace("**", "").replace("__", "").replace('`', "");
        let plain = plain.trim();
        if plain.is_empty() || points_elsewhere(plain) {
            return None;
        }
        let chars: Vec<char> = plain.chars().collect();
        Some(chars[chars.len().saturating_sub(WAITING_FOR_CHARS)..].iter().collect())
    })
}

/// The events that come only from a turn the user started: a prompt, a tool call, an approval, a turn that ended
/// or was stopped. They mark the agent `prompted`.
pub const TURN_EVENTS: [&str; 9] =
    ["UserPromptSubmit", "PreInvocation", "PreToolUse", "PostToolUse", "PermissionRequest", "PermissionResult", "Stop", "StopFailure", "Interrupt"];

/// Applies an event to the agent and returns the new record. `status_since` changes only when the status does.
pub fn apply_event(agent: &Agent, event: &str, input: &HookInput, now: u64) -> Agent {
    // A sub-agent working in the background says nothing about whether the agent itself waits for you.
    // Kimi Code's /new ends the old session after the new one started: that end is not the agent's.
    let old_session_ended = event == "SessionEnd"
        && matches!((&input.session_id, &agent.session_id), (Some(ended), Some(current)) if ended != current);
    if old_session_ended {
        return agent.clone();
    }
    let tool = input.tool_name.as_deref();
    // The approval this record waits for, when the hook that asked said which call it was (older records did not).
    let pending = agent.approval.as_deref().filter(|_| agent.status == Status::NeedsApproval);
    let status = if event == "PermissionRequest" {
        // Asked by the agent or by one of its sub-agents, the prompt blocks on the user all the same. Claude's
        // question tool also goes through a permission prompt; it stays a question.
        if asks_user(tool) { Status::NeedsReply } else { Status::NeedsApproval }
    } else if let Some(key) = pending
        && matches!(event, "PreToolUse" | "PostToolUse" | "PermissionResult")
    {
        match answers(key, event, input) {
            Answer::Answered => Status::Running,
            Answer::MovedOn => next_status(Status::Running, event, tool),
            Answer::Unrelated => Status::NeedsApproval,
        }
    } else if input.from_sub_agent {
        agent.status
    } else if event == "Stop" && input.background_work {
        Status::Running
    } else {
        next_status(agent.status, event, tool)
    };
    let mut next = agent.clone();
    if status != agent.status {
        next.status = status;
        next.status_since = now;
    }
    next.approval = if status != Status::NeedsApproval {
        None
    } else if event == "PermissionRequest" {
        Some(approval_key(input))
    } else {
        agent.approval.clone()
    };
    // Only a turn sends these, a sub-agent's included: from now on it has a conversation to resume. A startup hook
    // (SessionStart) or the end of the process is not one. A native resume, compaction or fork (Pi's /fork copies
    // the history) that names its conversation is: that conversation has history to reopen.
    let reopened = event == "SessionStart"
        && matches!(input.source.as_deref(), Some("resume" | "compact" | "fork"))
        && input.session_id.as_deref().is_some_and(|id| !id.trim().is_empty());
    if TURN_EVENTS.contains(&event) || (reopened && !input.from_sub_agent) {
        next.prompted = Some(true);
    }
    // A finished turn of the conversation itself; any other event, a sub-agent's Stop included, clears it.
    next.turn_done =
        status == Status::NeedsReply && matches!(event, "Stop" | "StopFailure") && !input.from_sub_agent && !input.background_work;
    // A sub-agent's events never name the conversation (a Codex sub-agent runs as a thread of its own).
    if input.session_id.is_some() && !input.from_sub_agent {
        next.session_id = input.session_id.clone();
    }
    if event == "Stop"
        && let Some(msg) = &input.last_message
    {
        next.last_message = Some(msg.chars().take(LAST_MESSAGE_CHARS).collect());
    }
    next.waiting_for = if !status.is_waiting() {
        None
    } else if asks_user(tool) && matches!(event, "PreToolUse" | "PermissionRequest") {
        // An explicit question tool can itself quote the question. Preserve its
        // request context when only this one-line detail reaches the sidebar.
        input.tool_detail.as_ref().map(|detail| {
            let question = detail.split_once(" questions: ").map_or(detail.as_str(), |(_, question)| question);
            if question.starts_with(['“', '‘', '"']) {
                format!("Answer {detail}")
            } else {
                detail.clone()
            }
        })
    } else if event == "PermissionRequest" {
        match (tool, &input.tool_detail) {
            (Some(tool), Some(detail)) => Some(format!("{tool}: {detail}")),
            (tool, detail) => tool.map(str::to_string).or_else(|| detail.clone()),
        }
    } else if event == "Stop" && !input.from_sub_agent {
        input.last_message.as_deref().and_then(closing_line)
    } else if status != agent.status {
        None
    } else {
        agent.waiting_for.clone()
    };
    next
}

pub fn run(kind: &str, event: &str) {
    // Errors go only to the local log; they must not pollute the hook protocol's output.
    std::panic::set_hook(Box::new(|_| {}));
    let outcome = std::panic::catch_unwind(|| handle(kind, event));
    let error = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e,
        Err(_) => "panic inside the hook".to_string(),
    };
    log_error(event, &error);
}

fn handle(kind: &str, event: &str) -> Res<()> {
    let Some(name) = std::env::var("BCA_ID").ok().filter(|n| !n.is_empty()) else {
        return Ok(());
    };
    if !agent::is_safe_name(&name) {
        return Err(format!("BCA_ID is not a valid name: {name:?}"));
    }
    let mut raw = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut raw) {
        log_error(event, &format!("Reading stdin failed: {e}"));
    }
    // Inside an isolated agent's container: the event goes into the spool for the app on the host (`sandbox`).
    if let Some(spool) = std::env::var_os("BCA_SPOOL").filter(|s| !s.is_empty()) {
        return crate::sandbox::write_spool(std::path::Path::new(&spool), kind, event, &raw);
    }
    if let Some(context) = apply(kind, event, &name, &raw, None)? {
        writeln!(std::io::stdout().lock(), "{context}").map_err(|e| format!("Writing the guide context failed: {e}"))?;
    }
    Ok(())
}

/// Applies an isolated agent's spooled event on the host exactly as `bca hook` would, the agent named by its spool
/// folder (`sandbox::ingest`). The tab's status dot is set through the record's pane; there is no hook output to
/// give back.
pub fn apply_spooled(name: &str, kind: &str, event: &str, raw: &str) -> Res<()> {
    agent::check_name(name)?;
    apply(kind, event, name, raw, Some(name)).map(|_| ())
}

/// A spool entry that could not be applied, in the same log as the hook's own errors.
pub fn log_spool_error(name: &str, message: &str) {
    log_error("spool", &format!("{name}: {message}"));
}

/// The hook's work after its input is read: the record's transition, the inbox receipt, the turn's checkpoint and
/// snapshot, and (for a host hook) the context to print. `spooled`: the agent whose spool this came from; its pane
/// is found through its record instead of the hook's environment, and no context is made.
fn apply(kind: &str, event: &str, name: &str, raw: &str, spooled: Option<&str>) -> Res<Option<String>> {
    let input = parse_input(raw);
    let lock = agent::lock()?;
    let Some(agent) = agent::load(name)? else {
        return Ok(None);
    };
    if foreign_caller(kind, &agent, &input) { return Ok(None); }
    if foreign_thread(kind, &agent.cwd, &input) { return Ok(None); }
    let updated = apply_event(&agent, event, &input, now_secs());
    agent::save(&updated)?;
    drop(lock);
    if event == "UserPromptSubmit" && !input.from_sub_agent {
        if let Some(prompt) = input.prompt.as_deref() {
            crate::inbox::acknowledge(&agent::bca_home(), &updated, prompt)?;
        }
    }
    if updated.status != agent.status {
        match spooled { Some(_) => announce_to_pane(&updated), None => announce_status(updated.status)? }
        // A turn ended: keep what the conversation needs to continue elsewhere (`checkpoint`), and what it
        // changed (`changes`; not while it only waits for an approval mid-turn).
        let stopped = matches!(updated.status, crate::status::Status::Idle | crate::status::Status::NeedsReply | crate::status::Status::NeedsApproval);
        if stopped && agent.status == crate::status::Status::Running {
            if crate::checkpoint::due(&agent::bca_home(), name) {
                crate::checkpoint::spawn_save(name);
            }
            if updated.status != crate::status::Status::NeedsApproval {
                crate::changes::spawn_record(name);
                crate::goals::driver::spawn_turn_ended(&agent::bca_home(), name, raw);
                crate::lead::driver::spawn_turn_ended(&agent::bca_home(), name, raw);
            }
        }
    }
    if spooled.is_some() {
        return Ok(None);
    }
    guide_context(kind, event, name, &agent, &input)
}

/// `announce_status` for a spooled event: the app sets the pane option on its own tmux server, through the pane
/// the record names. Best effort, as the dot is also drawn from the record.
fn announce_to_pane(record: &Agent) {
    if let Some(pane) = &record.pane_id {
        let tmux = crate::tmux::Tmux::from_env();
        let _ = tmux.run(["set-option", crate::tmux::USER_PANE_SCOPE, "-t", pane.as_str(), "@bca_status", record.status.name()]);
    }
}

fn guide_context(kind: &str, event: &str, name: &str, registered: &Agent, input: &HookInput) -> Res<Option<String>> {
    if !matches!(kind, "claude" | "codex" | "kimi")
        || kind != registered.kind.as_str()
        || input.from_sub_agent
    {
        return Ok(None);
    }
    let Some(session) = input.session_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let home = agent::bca_home();
    // A brand-new conversation gets the computer guide and its task. A started one gets only its task again after
    // /clear, compaction or resume, which drop what it was told; any other start under its name (a CLI run inside
    // the conversation) gets nothing.
    let fresh = registered.session_id.is_none();
    let restarted = matches!(input.source.as_deref(), Some("clear" | "compact" | "resume"));
    if event == "SessionStart" && !fresh && !(restarted && kind != "kimi") {
        return Ok(None);
    }
    if event != "SessionStart" && registered.session_id.as_deref() != Some(session) {
        return Ok(None);
    }
    let pending = home.join("computer-guide-pending").join(name);
    if kind == "kimi" {
        // Kimi ignores SessionStart output; its first prompt hook accepts plain context.
        if event == "SessionStart" {
            std::fs::create_dir_all(pending.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&pending, session).map_err(|e| e.to_string())?;
            return Ok(None);
        }
        if event != "UserPromptSubmit" { return Ok(None); }
        match std::fs::read_to_string(&pending) {
            Ok(expected) if expected == session => std::fs::remove_file(&pending).map_err(|e| e.to_string())?,
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
    } else if event != "SessionStart" {
        return Ok(None);
    }
    let task = task_note(&home, name).unwrap_or_else(|e| {
        log_error(event, &e);
        None
    });
    // Kimi is told nothing: BC Agents gives it no memory server.
    let memory = (kind != "kimi")
        .then(|| crate::hindsight::for_agent_in(&home, name, &registered.cwd))
        .flatten()
        .map(|m| crate::hindsight::session_note(&m));
    let task = match (task, memory) {
        (Some(t), Some(m)) => Some(format!("{t}\n\n{m}")),
        (t, m) => t.or(m),
    };
    let guide = if fresh || kind == "kimi" { Some(computer_note()?) } else { None };
    let context = match (guide, task) {
        (Some(g), Some(t)) => format!("{g}\n\n{t}"),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => return Ok(None),
    };
    let context = format!("{}\n\n{context}", talk_note()?);
    if kind == "kimi" { return Ok(Some(context)); }
    Ok(Some(serde_json::json!({"hookSpecificOutput": {
        "hookEventName":"SessionStart", "additionalContext":context
    }}).to_string()))
}

pub(crate) fn computer_note() -> Res<String> {
    // `bca` is spelled out once, at the start of the context (`talk_note`).
    let (command, browser, find) = ("bca computer guide", "bca browser guide", "bca find");
    Ok(format!("Prefer existing APIs and CLIs; for web pages read {browser} first, for windows on this Mac {command}; when the user mentions a file they sent, an earlier one or one from WeChat, look for candidates with {find} first. BC Agents has its own background screenshots, clicks, typing and scrolling, without Orca; when a foreground action meets user_active, switch to the background, do not work around it. --background-only allows only reading and setting text fields; do not retry without the limit. Open every screenshot path to look at it; do not widen foreground takeover, sending or transaction permission."))
}

/// How to reach the other conversations. Without it agents opened them by clicking through the window.
fn talk_note() -> Res<String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(talk_note_for(executable.to_str().ok_or("the BC Agents program path is not UTF-8")?))
}

/// `talk_note` for the BC Agents program at `path`.
pub(crate) fn talk_note_for(path: &str) -> String {
    let bca = crate::launch::sh_quote(path);
    format!("Below, bca means {bca}. Reach the other conversations in BC Agents with commands, not by screenshots and clicks: bca status shows who is there; bca read <conversation> shows its recent output; bca ask <conversation> <question> asks and waits for the answer; bca tell <conversation> <message> only tells. When a question comes with \"id ask-…\", answer it with bca reply <id> <answer>.")
}

#[derive(serde::Deserialize)]
struct TaskList {
    #[serde(default)]
    tasks: Vec<TaskEntry>,
}

#[derive(serde::Deserialize)]
struct TaskEntry {
    id: String,
    name: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    agents: Vec<String>,
}

/// The task this conversation belongs to (the app's `tasks.json`) and what to do with the task's goal file
/// (`goals/<id>.md`, the app's `taskgoals.rs`). Told at every start, so a conversation never works without it.
fn task_note(home: &std::path::Path, name: &str) -> Res<Option<String>> {
    let Some(text) = crate::app_session::read_optional_text(&home.join("tasks.json"))
        .map_err(|e| format!("Reading tasks.json failed: {e}"))? else { return Ok(None) };
    let list: TaskList = serde_json::from_str(&text).map_err(|e| format!("Parsing tasks.json failed: {e}"))?;
    let Some(task) = list.tasks.into_iter().find(|t| t.agents.iter().any(|a| a == name)) else {
        return Ok(None);
    };
    // Resident roles take their purpose from the instructions in their own folder.
    let project = std::path::Path::new(&task.project);
    if project == home.join("pm") || project == home.join("daily") || project.parent() == Some(home.join("bots").as_path()) {
        return Ok(None);
    }
    let file = home.join("goals").join(format!("{}.md", task.id));
    let (task_name, path) = (task.name, file.display());
    let goal = match crate::app_session::read_optional_text(&file) {
        Ok(text) => text.unwrap_or_default(),
        Err(e) => return Ok(Some(format!("In BC Agents you belong to the task \"{task_name}\", and your name is `{name}`. The task file {path} cannot be read right now ({e}). Leave the file as it is and carry on with what the user asked."))),
    };
    let note = if written(&goal) {
        format!("In BC Agents you belong to the task \"{task_name}\", and your name is `{name}`. The task's end point, focus and checklist are in {path}; read it before you start. When you finish a checklist step, change that line's `- [ ]` to `- [x]`; leave steps marked with another `@name` at the end, and wait for me to hand you the unmarked ones. Findings and decisions other conversations need go under \"# Notes\" as one line `- date content`. Ask me before changing the end point or focus. When what the user asks does not match this end point, do as the user says, do not follow or change the file, and tell me.")
    } else {
        format!("In BC Agents you belong to the task \"{task_name}\", and your name is `{name}`. The task's end point, focus and checklist are not written yet; the file is {path} (it may not exist yet). Once the conversation makes clear what this task should achieve, draft it: \"# Goal\" says in a sentence or two what done looks like, \"# Focus\" the one thing to push now, \"# Checklist\" one step per line `- [ ] `, and \"# Notes\" stays empty. Read the file again just before drafting; if another conversation has written it, follow that and do not overwrite it. Tell me when it is written and I will confirm; do not interrupt what I asked you to do for the draft. If another conversation wrote it and your work does not match it, do as the user says, leave it unchanged and tell me.")
    };
    Ok(Some(format!("{note} When you have checked work for this task, record it with `bca sign [--changes] [--commit HASH] what you checked`.")))
}

/// Same rule as the app's `taskgoals::written`: a goal file counts once it says more than its headings.
fn written(text: &str) -> bool {
    text.lines().map(str::trim).any(|l| !l.is_empty() && !l.starts_with('#'))
}

/// Writes the pane option `@bca_status` (the tab bar draws its dot from it) only when the status really changed.
/// Uses the server `TMUX` in the environment names (`-S <socket path>`); skipped without TMUX or TMUX_PANE.
/// This is the only tmux command the hook runs.
fn announce_status(status: Status) -> Res<()> {
    let var = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    let (Some(tmux_var), Some(mut pane)) = (var("TMUX"), var("TMUX_PANE")) else {
        return Ok(());
    };
    // psmux's TMUX_PANE is `%N` of its own session server, which another session's `%N` may share; the agent's
    // record keeps the session-qualified id (`tmux::ids`).
    if cfg!(windows)
        && let Some(id) = var("BCA_ID")
        && let Ok(Some(record)) = agent::load(&id)
        && let Some(qualified) = record.pane_id.filter(|p| p.starts_with('=') && p.ends_with(&format!(".{pane}")))
    {
        pane = qualified;
    }
    let socket = tmux_var.split(',').next().unwrap_or_default();
    let mut cmd = crate::platform::command(find_tmux_bin());
    // psmux (Windows) cannot be reached by socket path; its `TMUX` path ends in the server's `-L` name.
    let (flag, socket) = if cfg!(windows) { ("-L", socket.rsplit(['/', '\\']).next().unwrap_or(socket)) } else { ("-S", socket) };
    cmd.args([flag, socket, "set-option", crate::tmux::USER_PANE_SCOPE, "-t", &pane, "@bca_status", status.name()]).stdin(Stdio::null());
    run_command(cmd).map(|_| ())
}

fn log_error(event: &str, message: &str) {
    let path = agent::bca_home().join("hook-errors.log");
    let _ = std::fs::create_dir_all(agent::bca_home());
    // When writing the log itself fails there is nowhere else to report it.
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {event}: {}", now_secs(), message.replace('\n', " "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Kind;
    use crate::status::Status;

    fn agent(status: Status) -> Agent {
        Agent {
            name: "claude-p".to_string(),
            kind: Kind::Claude,
            command: "claude".to_string(),
            cwd: "/tmp".to_string(),
            created_at: 100,
            status,
            status_since: 100,
            window_id: Some("@1".to_string()),
            pane_id: Some("%1".to_string()),
            session_id: None,
            last_message: None,
            waiting_for: None, approval: None,
            model: None,
            effort: None,
            label: None,
            prompted: None, turn_done: false, rev: 0,
        }
    }

    #[test]
    fn only_a_turn_marks_the_agent_prompted_and_nothing_takes_it_back() {
        let fresh = Agent { prompted: Some(false), ..agent(Status::Starting) };
        // opencode's startup hook names no session and makes it idle: still no turn.
        let started = apply_event(&fresh, "SessionStart", &HookInput::default(), 2);
        assert_eq!((started.status, started.prompted), (Status::Idle, Some(false)));
        let ended = apply_event(&started, "SessionEnd", &HookInput::default(), 3);
        assert_eq!(ended.prompted, Some(false));
        for event in TURN_EVENTS {
            assert_eq!(apply_event(&fresh, event, &HookInput::default(), 2).prompted, Some(true), "{event}");
        }
        // An ID-less prompt, then a startup and an end: it keeps its turn.
        let mut later = apply_event(&fresh, "UserPromptSubmit", &HookInput::default(), 2);
        for event in ["SessionStart", "SessionEnd", "Notification"] {
            later = apply_event(&later, event, &HookInput::default(), 3);
            assert_eq!(later.prompted, Some(true), "{event}");
        }
        // A native resume of a named conversation has history even before a new prompt; a plain startup does not.
        let input = |source: &str, id: Option<&str>| HookInput { source: Some(source.into()), session_id: id.map(Into::into), ..Default::default() };
        let picked = apply_event(&fresh, "SessionStart", &input("resume", Some("old-conversation")), 2);
        assert_eq!((picked.prompted, picked.session_id.as_deref()), (Some(true), Some("old-conversation")));
        assert_eq!(apply_event(&fresh, "SessionStart", &input("compact", Some("c")), 2).prompted, Some(true));
        // Pi's /fork starts a session that carries the history over.
        assert_eq!(apply_event(&fresh, "SessionStart", &input("fork", Some("/s/forked.jsonl")), 2).prompted, Some(true));
        assert_eq!(apply_event(&fresh, "SessionStart", &input("new", Some("/s/new.jsonl")), 2).prompted, Some(false));
        assert_eq!(apply_event(&fresh, "SessionStart", &input("resume", None), 2).prompted, Some(false));
        assert_eq!(apply_event(&fresh, "SessionStart", &input("startup", Some("new")), 2).prompted, Some(false));
        // A record from before the field gains it from its next turn only.
        assert_eq!(apply_event(&agent(Status::Idle), "SessionStart", &HookInput::default(), 2).prompted, None);
    }

    #[test]
    fn opencode_and_pi_hooks_touch_only_their_own_records() {
        let none = HookInput::default();
        let mut a = agent(Status::Running);
        for kind in ["opencode", "pi", "antigravity", "stepfun", "qwen"] {
            assert!(foreign_caller(kind, &a, &none), "{kind} must not touch a Claude record");
        }
        assert!(!foreign_caller("claude", &a, &none));
        a.kind = Kind::OpenCode;
        assert!(!foreign_caller("opencode", &a, &none));
        assert!(foreign_caller("pi", &a, &none));
        a.kind = Kind::Pi;
        assert!(!foreign_caller("pi", &a, &none));
        assert!(foreign_caller("opencode", &a, &none));
        a.kind = Kind::Qwen;
        assert!(!foreign_caller("qwen", &a, &none));
        assert!(foreign_caller("qwen", &a, &HookInput { from_sub_agent: true, ..HookInput::default() }));
    }

    #[test]
    fn only_a_finished_turn_is_marked_done() {
        let step = |a: &Agent, event: &str, raw: &str| apply_event(a, event, &parse_input(raw), 200);
        let ask = r#"{"session_id":"s","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which?"}]}}"#;
        let asked = step(&agent(Status::Running), "PreToolUse", ask);
        assert_eq!((asked.status, asked.turn_done), (Status::NeedsReply, false), "an open question is no finished turn");
        let prompted = step(&agent(Status::Running), "PermissionRequest", ask);
        assert_eq!((prompted.status, prompted.turn_done), (Status::NeedsReply, false));
        let done = step(&step(&asked, "PostToolUse", ask), "Stop", r#"{"session_id":"s","last_assistant_message":"Done."}"#);
        assert_eq!((done.status, done.turn_done), (Status::NeedsReply, true));
        assert!(step(&agent(Status::Running), "StopFailure", r#"{"session_id":"s"}"#).turn_done);
        // A sub-agent's Stop is not the conversation's; anything after a finished turn clears the mark until the next.
        assert!(!step(&agent(Status::Running), "Stop", r#"{"session_id":"s","agent_id":"sub-1"}"#).turn_done);
        assert!(!step(&done, "PostToolUse", r#"{"session_id":"s","tool_name":"Bash","agent_id":"sub-1"}"#).turn_done);
        assert!(!step(&done, "Notification", "{}").turn_done);
        assert!(!step(&done, "UserPromptSubmit", "{}").turn_done);
        assert!(!step(&done, "PermissionRequest", r#"{"session_id":"s","tool_name":"Bash"}"#).turn_done);
        assert!(!step(&agent(Status::Running), "Interrupt", "{}").turn_done, "an interrupted turn did not finish");
        // Antigravity's Stop while its background tasks still run is no finished turn either.
        assert!(!step(&agent(Status::Running), "Stop", r#"{"session_id":"s","fullyIdle":false}"#).turn_done);
    }

    /// What BC Agents' opencode plugin and Pi extension send (integrations/*/bca-status.*), through the usual rules.
    #[test]
    fn opencode_plugin_events_walk_start_run_done_ask_and_approval() {
        let mut a = agent(Status::Starting);
        a.kind = Kind::OpenCode;
        let step = |a: &Agent, event: &str, raw: &str| apply_event(a, event, &parse_input(raw), 200);
        let a1 = step(&a, "SessionStart", "{}");
        assert_eq!(a1.status, Status::Idle);
        let a2 = step(&a1, "SessionStart", r#"{"session_id":"ses_1","source":"startup"}"#);
        assert_eq!((a2.status, a2.session_id.as_deref()), (Status::Idle, Some("ses_1")));
        let a3 = step(&a2, "UserPromptSubmit", r#"{"session_id":"ses_1"}"#);
        assert_eq!(a3.status, Status::Running);
        let a4 = step(&a3, "PermissionRequest", r#"{"session_id":"ses_1","tool_name":"bash","tool_input":{"command":"echo bca-mock"}}"#);
        assert_eq!((a4.status, a4.waiting_for.as_deref()), (Status::NeedsApproval, Some("bash: echo bca-mock")));
        let a5 = step(&a4, "PermissionResult", r#"{"session_id":"ses_1","tool_name":"permission"}"#);
        assert_eq!(a5.status, Status::Running);
        let a6 = step(&a5, "Stop", r#"{"session_id":"ses_1","last_assistant_message":"I can do either.\n\nWhich option do you prefer?"}"#);
        assert_eq!(a6.status, Status::NeedsReply);
        assert_eq!(a6.waiting_for.as_deref(), Some("Which option do you prefer?"));
        let q = step(&a3, "PreToolUse", r#"{"session_id":"ses_1","tool_name":"ask_question","tool_input":{"questions":[{"question":"Which file?"}]}}"#);
        assert_eq!((q.status, q.waiting_for.as_deref()), (Status::NeedsReply, Some("Which file?")));
        assert_eq!(step(&q, "PostToolUse", r#"{"tool_name":"ask_question"}"#).status, Status::Running);
        assert_eq!(step(&a3, "Interrupt", r#"{"session_id":"ses_1"}"#).status, Status::NeedsReply);
    }

    #[test]
    fn pi_extension_reports_the_session_file_as_the_id() {
        let mut a = agent(Status::Starting);
        a.kind = Kind::Pi;
        let file = "/Users/x/.pi/agent/sessions/--w--/2026-11-23T10-00-00_abc.jsonl";
        let started = apply_event(&a, "SessionStart", &parse_input(&format!(r#"{{"session_id":"{file}"}}"#)), 1);
        assert_eq!((started.status, started.session_id.as_deref()), (Status::Idle, Some(file)));
        let done = apply_event(&started, "Stop", &parse_input(&format!(r#"{{"session_id":"{file}","last_assistant_message":"Done."}}"#)), 2);
        assert_eq!((done.status, done.last_message.as_deref()), (Status::NeedsReply, Some("Done.")));
    }

    #[test]
    fn parse_input_reads_fields() {
        let i = parse_input(r#"{"tool_name":"Bash","session_id":"abc","last_assistant_message":"Done","x":1}"#);
        assert_eq!(i.tool_name.as_deref(), Some("Bash"));
        assert_eq!(i.session_id.as_deref(), Some("abc"));
        assert_eq!(i.last_message.as_deref(), Some("Done"));
        assert_eq!(parse_input(""), HookInput::default());
        assert_eq!(parse_input("not json"), HookInput::default());
        assert_eq!(parse_input(r#"{"tool_name":5}"#), HookInput::default());
    }

    #[test]
    fn since_changes_only_with_status() {
        let a = agent(Status::Running);
        let same = apply_event(&a, "PreToolUse", &HookInput::default(), 500);
        assert_eq!(same.status_since, 100);
        let changed = apply_event(&a, "Stop", &HookInput::default(), 500);
        assert_eq!(changed.status, Status::NeedsReply);
        assert_eq!(changed.status_since, 500);
        assert_eq!(a.status_since, 100, "the original is left unchanged");
    }

    #[test]
    fn stop_records_last_message_truncated_to_300_chars() {
        let long: String = "é".repeat(400);
        let input = HookInput { last_message: Some(long), ..Default::default() };
        let out = apply_event(&agent(Status::Running), "Stop", &input, 5);
        assert_eq!(out.last_message.as_ref().unwrap().chars().count(), 300);
        let other = apply_event(&agent(Status::Running), "UserPromptSubmit", &input, 5);
        assert_eq!(other.last_message, None);
    }

    #[test]
    fn a_waiting_agent_records_what_it_waits_for() {
        let asks = parse_input(r#"{"tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which database?"},{"question":"Migrate?"}]}}"#);
        let asked = apply_event(&agent(Status::Running), "PreToolUse", &asks, 5);
        assert_eq!(asked.waiting_for.as_deref(), Some("2 questions: Which database?"));
        let answered = apply_event(&asked, "PostToolUse", &asks, 6);
        assert_eq!((answered.status, answered.waiting_for), (Status::Running, None));

        let shell = parse_input(r#"{"tool_name":"Bash","tool_input":{"command":"npm publish \\\n  --tag next"}}"#);
        let approval = apply_event(&agent(Status::Running), "PermissionRequest", &shell, 5);
        assert_eq!(approval.waiting_for.as_deref(), Some("Bash: npm publish \\"));
        let edit = parse_input(r#"{"tool_name":"Edit","tool_input":{"file_path":"/repo/app/config.toml"}}"#);
        assert_eq!(apply_event(&agent(Status::Running), "PermissionRequest", &edit, 5).waiting_for.as_deref(), Some("Edit: config.toml"));
        let codex = parse_input(r#"{"tool_name":"shell","tool_input":{"command":["bash","-lc","git push"]}}"#);
        assert_eq!(apply_event(&agent(Status::Running), "PermissionRequest", &codex, 5).waiting_for.as_deref(), Some("shell: bash -lc git push"));
        let bare = parse_input(r#"{"tool_name":"Bash"}"#);
        assert_eq!(apply_event(&agent(Status::Running), "PermissionRequest", &bare, 5).waiting_for.as_deref(), Some("Bash"));
        assert_eq!(apply_event(&approval, "PostToolUse", &shell, 6).waiting_for, None);
    }

    #[test]
    fn quoted_examples_and_explicit_question_tools_keep_their_context() {
        let reply = format!("{}\nYou could ask the admin:\n“What is device A's usage number?”", "Background. ".repeat(200));
        let input = HookInput { last_message: Some(reply), ..HookInput::default() };
        let stopped = apply_event(&agent(Status::Running), "Stop", &input, 5);
        assert_eq!(stopped.status, Status::NeedsReply);
        assert_eq!(stopped.waiting_for.as_deref(), Some("“What is device A's usage number?”"));
        let input = HookInput { tool_name: Some("AskUserQuestion".into()), tool_detail: Some("“What is device A's number?”".into()), ..HookInput::default() };
        let asked = apply_event(&agent(Status::Running), "PreToolUse", &input, 5);
        assert_eq!(asked.status, Status::NeedsReply);
        assert_eq!(asked.waiting_for.as_deref(), Some("Answer “What is device A's number?”"));
        let input = HookInput { tool_detail: Some("2 questions: “What is the number?”".into()), ..input };
        let asked = apply_event(&agent(Status::Running), "PreToolUse", &input, 5);
        assert_eq!(asked.waiting_for.as_deref(), Some("Answer 2 questions: “What is the number?”"));
    }

    #[test]
    fn a_finished_turn_keeps_its_closing_line_even_when_the_reply_is_long() {
        let reply = format!("{}\n\n- Fixed three places\n\n**Shall I merge now?**\n", "Earlier text. ".repeat(200));
        let input = HookInput { last_message: Some(reply), ..Default::default() };
        let stopped = apply_event(&agent(Status::Running), "Stop", &input, 5);
        assert_eq!(stopped.waiting_for.as_deref(), Some("Shall I merge now?"));
        let list = HookInput { last_message: Some("Done:\n1. First step\n> - `cargo test` passes".into()), ..Default::default() };
        assert_eq!(apply_event(&agent(Status::Running), "Stop", &list, 5).waiting_for.as_deref(), Some("cargo test passes"));
        let long = HookInput { last_message: Some(format!("{}the end?", "é".repeat(400))), ..Default::default() };
        let kept = apply_event(&agent(Status::Running), "Stop", &long, 5).waiting_for.unwrap();
        assert!(kept.chars().count() == 200 && kept.ends_with("the end?"), "{kept}");
        let fenced = HookInput { last_message: Some("Installed; it takes effect after a restart.\n\nTo look, run this:\n```sh\nopen -a Preview '/tmp/a.pdf'\n```\n---\n".into()), ..Default::default() };
        assert_eq!(apply_event(&agent(Status::Running), "Stop", &fenced, 5).waiting_for.as_deref(), Some("Installed; it takes effect after a restart."));
        // Replies often end on citations, sources or file paths; the closing line is the sentence before them.
        let closing = |reply: &str| {
            let input = HookInput { last_message: Some(reply.into()), ..Default::default() };
            apply_event(&agent(Status::Running), "Stop", &input, 5).waiting_for
        };
        assert_eq!(
            closing("The sheet is updated, now at 4/5.\n\n::codex-file-citation{path=\"/Users/example/out/progress.xlsx\" artifact_kind=\"workbook\"}").as_deref(),
            Some("The sheet is updated, now at 4/5.")
        );
        assert_eq!(
            closing("The data is all checked; shall I go on with section two?\n\nSources:\n- [Monthly actives (a site)](https://example.com/a)\n- https://example.com/b").as_deref(),
            Some("The data is all checked; shall I go on with section two?")
        );
        assert_eq!(closing("The comparison is written; read the conclusion first.\n\nThe files are here:\n/Users/example/project/comparison.md\n~/notes/b.md").as_deref(), Some("The comparison is written; read the conclusion first."));
        assert_eq!(closing("See [the design](https://example.com/d) and /tmp/a.png").as_deref(), Some("See [the design](https://example.com/d) and /tmp/a.png"));
        assert_eq!(closing("Sources:\n- https://example.com/a"), None);
        let version = HookInput { last_message: Some("Version 3.2 is released".into()), ..Default::default() };
        assert_eq!(apply_event(&agent(Status::Running), "Stop", &version, 5).waiting_for.as_deref(), Some("Version 3.2 is released"));
        // The next prompt, a sub-agent's events and background work leave nothing stale behind.
        assert_eq!(apply_event(&stopped, "UserPromptSubmit", &HookInput::default(), 6).waiting_for, None);
        let sub = parse_input(r#"{"tool_name":"Bash","agent_id":"a80d08fb6413ebdaf"}"#);
        assert_eq!(apply_event(&stopped, "PostToolUse", &sub, 6).waiting_for.as_deref(), Some("Shall I merge now?"));
        let busy = HookInput { last_message: Some("Still running".into()), background_work: true, ..Default::default() };
        assert_eq!(apply_event(&agent(Status::Running), "Stop", &busy, 5).waiting_for, None);
        assert_eq!(apply_event(&agent(Status::Running), "Stop", &HookInput::default(), 5).waiting_for, None);
    }

    #[test]
    fn a_sub_agents_tools_do_not_wake_a_session_that_waits() {
        let sub = parse_input(r#"{"tool_name":"Bash","agent_id":"a80d08fb6413ebdaf","agent_type":"general-purpose"}"#);
        assert_eq!(apply_event(&agent(Status::NeedsReply), "PostToolUse", &sub, 5).status, Status::NeedsReply);
        let own = parse_input(r#"{"tool_name":"Bash"}"#);
        assert_eq!(apply_event(&agent(Status::NeedsReply), "PostToolUse", &own, 5).status, Status::Running);
        // Kimi Code names its own agent "main" when it stops to ask (11-09: BC Agents kept showing running).
        let kimi_asks = parse_input(r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","agent_id":"main"}"#);
        assert_eq!(apply_event(&agent(Status::Running), "PermissionRequest", &kimi_asks, 5).status, Status::NeedsApproval);
    }

    #[test]
    fn an_old_session_ending_after_a_new_one_started_is_ignored() {
        // Kimi Code's /new: SessionStart for the new session, then SessionEnd for the old one (11-09).
        let started = apply_event(&agent(Status::Idle), "SessionStart", &HookInput { session_id: Some("new".into()), ..Default::default() }, 5);
        let old_end = HookInput { session_id: Some("old".into()), ..Default::default() };
        let after = apply_event(&started, "SessionEnd", &old_end, 6);
        assert_eq!((after.status, after.session_id.as_deref()), (Status::Idle, Some("new")));
        let own_end = HookInput { session_id: Some("new".into()), ..Default::default() };
        assert_eq!(apply_event(&started, "SessionEnd", &own_end, 7).status, Status::Exited);
        assert_eq!(apply_event(&agent(Status::Idle), "SessionEnd", &old_end, 7).status, Status::Exited);
    }

    #[test]
    fn activity_recovers_a_false_exit_but_a_dead_pane_still_shows_exited() {
        use crate::agent::PaneInfo;
        use std::collections::HashMap;
        let mut original = agent(Status::Running);
        original.session_id = Some("same-conversation".into());
        original.label = Some("Two-person IM".into());
        let ended = apply_event(&original, "SessionEnd", &HookInput::default(), 200);
        let own = parse_input(r#"{"tool_name":"exec_command","session_id":"same-conversation"}"#);
        let active = apply_event(&ended, "PostToolUse", &own, 300);
        assert_eq!(active.status, Status::Running);
        assert_eq!(active.status_since, 300);
        assert_eq!(active.session_id, original.session_id);
        assert_eq!(active.label, original.label);
        let live = HashMap::from([("%1".into(), PaneInfo { dead: false, window_id: "@1".into(), index: 0 })]);
        assert_eq!(active.effective_status(&live), Status::Running);
        let dead = HashMap::from([("%1".into(), PaneInfo { dead: true, window_id: "@1".into(), index: 0 })]);
        assert_eq!(active.effective_status(&dead), Status::Exited);
        assert_eq!(active.effective_status(&HashMap::new()), Status::Exited);
        let sub = parse_input(r#"{"tool_name":"Bash","agent_id":"child"}"#);
        assert_eq!(apply_event(&ended, "PostToolUse", &sub, 300).status, Status::Exited);
        assert_eq!(apply_event(&active, "Stop", &HookInput::default(), 400).status, Status::NeedsReply);
    }

    #[test]
    fn codex_background_thread_in_another_folder_leaves_the_conversation_alone() {
        // 11-22: Codex's memory consolidation ran in ~/.codex/memories under the conversation's BCA_ID; its events
        // replaced the session ID and its end marked the live conversation exited.
        let memories = parse_input(r#"{"session_id":"memory","cwd":"/Users/x/.codex/memories","hook_event_name":"SessionEnd"}"#);
        assert_eq!(memories.cwd.as_deref(), Some("/Users/x/.codex/memories"));
        assert!(foreign_thread("codex", "/tmp", &memories));
        // The conversation itself, also when macOS names the same folder through its symlink. Skipped elsewhere:
        // only macOS has /tmp as a symlink to /private/tmp, so on Linux the two are different folders.
        let own = parse_input(r#"{"session_id":"chat","cwd":"/private/tmp"}"#);
        if cfg!(target_os = "macos") {
            assert!(!foreign_thread("codex", "/tmp", &own));
        }
        assert!(!foreign_thread("codex", "/tmp", &parse_input(r#"{"session_id":"chat"}"#)));
        // Claude's hook cwd follows `cd` inside the conversation, so it says nothing about which thread it is.
        assert!(!foreign_thread("claude", "/tmp", &memories));
    }

    /// Walk one conversation through hook payloads, as `bca hook` would apply them one after another.
    fn walk(start: &Agent, steps: &[(&str, &str)]) -> Agent {
        steps.iter().enumerate().fold(start.clone(), |a, (i, (event, raw))| apply_event(&a, event, &parse_input(raw), 200 + i as u64))
    }

    #[test]
    fn a_sub_agents_approval_request_puts_the_conversation_in_the_waiting_list() {
        // Claude Code and Codex mark a sub-agent's hooks with agent_id, PermissionRequest included (Claude's common
        // hook fields carry `agent_id`; Codex's permission-request schema lists it). The prompt still blocks on the
        // user: before, BC Agents dropped the event and kept showing it as running.
        for (kind, raw) in [
            (Kind::Claude, r#"{"session_id":"s","hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"git push"},"agent_id":"a7f","agent_type":"general-purpose"}"#),
            (Kind::Codex, r#"{"session_id":"s","turn_id":"t","hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"git push"},"agent_id":"a7f","agent_type":"worker"}"#),
        ] {
            let mut a = agent(Status::Running);
            a.kind = kind;
            a.session_id = Some("s".into());
            let asked = apply_event(&a, "PermissionRequest", &parse_input(raw), 5);
            assert_eq!((asked.status, asked.waiting_for.as_deref()), (Status::NeedsApproval, Some("Bash: git push")), "{kind:?}");
            // Another sub-agent's or the agent's own other tools finishing do not answer it.
            let other_sub = apply_event(&asked, "PostToolUse", &parse_input(r#"{"tool_name":"Read","tool_input":{"file_path":"/r/a"},"agent_id":"b22"}"#), 6);
            assert_eq!(other_sub.status, Status::NeedsApproval, "{kind:?}");
            // The approved command finishing in that sub-agent does.
            let done = apply_event(&other_sub, "PostToolUse", &parse_input(r#"{"tool_name":"Bash","tool_input":{"command":"git push"},"agent_id":"a7f"}"#), 7);
            assert_eq!((done.status, done.waiting_for.as_deref()), (Status::Running, None), "{kind:?}");
        }
    }

    #[test]
    fn claudes_question_tool_also_asks_for_permission_and_stays_a_question() {
        // Claude Code's AskUserQuestion answers checkPermissions with `ask`, so PermissionRequest follows its
        // PreToolUse. It was shown as needing approval for "AskUserQuestion: …", sorted with approvals.
        let question = r#"{"tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which database?","options":[]}]}}"#;
        let asked = walk(&agent(Status::Running), &[("PreToolUse", question), ("PermissionRequest", question)]);
        assert_eq!((asked.status, asked.waiting_for.as_deref()), (Status::NeedsReply, Some("Which database?")));
        assert_eq!(walk(&asked, &[("PostToolUse", question)]).status, Status::Running);
    }

    #[test]
    fn a_parallel_tool_finishing_does_not_clear_another_calls_approval() {
        // Claude runs read-only tools side by side; a Read outside the project asks while another one finishes.
        let a = walk(&agent(Status::Running), &[
            ("PreToolUse", r#"{"tool_name":"Read","tool_input":{"file_path":"/repo/a.rs"}}"#),
            ("PreToolUse", r#"{"tool_name":"Read","tool_input":{"file_path":"/etc/hosts"}}"#),
            ("PermissionRequest", r#"{"tool_name":"Read","tool_input":{"file_path":"/etc/hosts"}}"#),
            ("PostToolUse", r#"{"tool_name":"Read","tool_input":{"file_path":"/repo/a.rs"}}"#),
        ]);
        assert_eq!((a.status, a.waiting_for.as_deref()), (Status::NeedsApproval, Some("Read: hosts")));
        let approved = walk(&a, &[("PostToolUse", r#"{"tool_name":"Read","tool_input":{"file_path":"/etc/hosts"}}"#)]);
        assert_eq!(approved.status, Status::Running);
        // Codex reports no PreToolUse; a parallel command finishing after the request is the same story.
        let codex = walk(&agent(Status::Running), &[
            ("PermissionRequest", r#"{"tool_name":"shell","tool_input":{"command":["bash","-lc","git push"]}}"#),
            ("PostToolUse", r#"{"tool_name":"shell","tool_input":{"command":["bash","-lc","ls"]}}"#),
        ]);
        assert_eq!(codex.status, Status::NeedsApproval);
        assert_eq!(walk(&codex, &[("PostToolUse", r#"{"tool_name":"shell","tool_input":{"command":["bash","-lc","git push"]}}"#)]).status, Status::Running);
    }

    #[test]
    fn an_approval_ends_when_its_owner_moves_on_even_without_a_result() {
        // Claude reports a failed call with PostToolUseFailure, which BC Agents does not hook: the approved command
        // failed and the agent started its next tool. That next start ends the approval.
        let asked = walk(&agent(Status::Running), &[("PermissionRequest", r#"{"tool_name":"Bash","tool_input":{"command":"npm test"}}"#)]);
        let next = walk(&asked, &[("PreToolUse", r#"{"tool_name":"Edit","tool_input":{"file_path":"/r/a.rs"}}"#)]);
        assert_eq!((next.status, next.approval.as_deref(), next.waiting_for.as_deref()), (Status::Running, None, None));
        // The same call starting again (a duplicate report) changes nothing; a sub-agent starting one neither.
        assert_eq!(walk(&asked, &[("PreToolUse", r#"{"tool_name":"Bash","tool_input":{"command":"npm test"}}"#)]).status, Status::NeedsApproval);
        assert_eq!(walk(&asked, &[("PreToolUse", r#"{"tool_name":"Bash","tool_input":{"command":"ls"},"agent_id":"s1"}"#)]).status, Status::NeedsApproval);
        // Moving on to a question is a question.
        let ask = walk(&asked, &[("PreToolUse", r#"{"tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Continue?"}]}}"#)]);
        assert_eq!((ask.status, ask.waiting_for.as_deref()), (Status::NeedsReply, Some("Continue?")));
    }

    #[test]
    fn a_sub_agents_approval_ends_with_that_sub_agent_or_the_turn() {
        let sub = r#"{"tool_name":"WebFetch","tool_input":{"url":"https://example.com"},"agent_id":"a7f"}"#;
        let asked = walk(&agent(Status::Running), &[("PermissionRequest", sub)]);
        assert_eq!((asked.status, asked.waiting_for.as_deref()), (Status::NeedsApproval, Some("WebFetch: https://example.com")));
        // Denied: the sub-agent carries on with something else.
        assert_eq!(walk(&asked, &[("PreToolUse", r#"{"tool_name":"Grep","tool_input":{"pattern":"x"},"agent_id":"a7f"}"#)]).status, Status::Running);
        // The agent's own tools do not answer a sub-agent's prompt, but the sub-agent's result coming back does.
        assert_eq!(walk(&asked, &[("PostToolUse", r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#)]).status, Status::NeedsApproval);
        assert_eq!(walk(&asked, &[("PostToolUse", r#"{"tool_name":"Task","tool_input":{"prompt":"look"}}"#)]).status, Status::Running);
        // The turn ending or the user typing ends it too.
        assert_eq!(walk(&asked, &[("Stop", "{}")]).status, Status::NeedsReply);
        assert_eq!(walk(&asked, &[("UserPromptSubmit", "{}")]).status, Status::Running);
        // A sub-agent's own session (a Codex sub-agent thread) never replaces the conversation's.
        let mut named = agent(Status::Running);
        named.session_id = Some("main-session".into());
        let after = walk(&named, &[("PermissionRequest", r#"{"session_id":"sub-thread","tool_name":"Bash","agent_id":"a7f"}"#)]);
        assert_eq!(after.session_id.as_deref(), Some("main-session"));
    }

    #[test]
    fn a_record_from_an_older_bca_keeps_the_plain_rules() {
        // Written before `approval` existed: any tool result ends the approval, as it used to.
        let mut old = agent(Status::NeedsApproval);
        old.waiting_for = Some("Bash: git push".into());
        assert_eq!(walk(&old, &[("PostToolUse", r#"{"tool_name":"Read"}"#)]).status, Status::Running);
        assert_eq!(walk(&old, &[("PreToolUse", r#"{"tool_name":"Read"}"#)]).status, Status::NeedsApproval);
        let raw = serde_json::to_string(&walk(&agent(Status::Running), &[("PermissionRequest", r#"{"tool_name":"Bash","tool_input":{"command":"git push"}}"#)])).unwrap();
        assert!(raw.contains(r#""approval":"\u001fBash\u001fgit push""#), "{raw}");
        assert!(!serde_json::to_string(&walk(&agent(Status::Running), &[("Stop", "{}")])).unwrap().contains("approval"));
    }

    #[test]
    fn session_id_recorded() {
        let input = HookInput { session_id: Some("s1".to_string()), ..Default::default() };
        assert_eq!(apply_event(&agent(Status::Starting), "SessionStart", &input, 5).session_id.as_deref(), Some("s1"));
    }
}
