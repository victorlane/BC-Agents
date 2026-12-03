//! Durable input for a desktop conversation. Native input stays on the same pane.
use crate::agent::{Agent, Kind, Res, now_secs};
use crate::app_session::{FileStamp, write_atomic};
use crate::status::Status;
use crate::tmux::Tmux;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Delivering,
    Written,
    Received,
    Unknown,
    Cancelled,
}

/// The last delivery check that held the first queued message. Only these labels reach status.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueWait {
    Approval,
    Starting,
    Exited,
    Composer,
    InputBusy,
    Welcome,
    Session,
    Target,
    Unavailable,
    #[serde(other)]
    Unchecked,
}

impl QueueWait {
    pub fn description(self) -> &'static str {
        match self {
            Self::Approval => "the conversation needs approval",
            Self::Starting => "the conversation is starting",
            Self::Exited => "the conversation has ended",
            Self::Composer => "the input box has a draft or could not be recognized",
            Self::InputBusy => "the pane is busy receiving other input",
            Self::Welcome => "the Codex welcome prompt is not ready",
            Self::Session => "Codex has yet to identify the session for the previous message",
            Self::Target => "the target pane is not ready",
            Self::Unavailable => "the last delivery check could not finish",
            Self::Unchecked => "the inbox worker has yet to report a reason",
        }
    }
}

/// A conversation's unsent messages, as `bca status` reports them: how many, when the oldest was created, and why
/// the first in line is still waiting.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Queued {
    pub count: usize,
    pub oldest: u64,
    pub reason: QueueWait,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub id: String,
    pub agent: String,
    pub session_id: Option<String>,
    /// The Codex process at the welcome prompt, before it has a native session ID. A respawn can reuse the pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_pane_pid: Option<u32>,
    pub pane: String,
    pub cwd: String,
    pub agent_created_at: u64,
    pub created_at: u64,
    #[serde(default)]
    pub queued_at_ns: u64,
    pub text: String,
    pub phase: Phase,
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_wait: Option<QueueWait>,
    #[serde(default)]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub stop_file: Option<PathBuf>,
    #[serde(default)]
    pub transcript: Option<PathBuf>,
    #[serde(default)]
    pub transcript_offset: u64,
    #[serde(default)]
    pub transcript_scanned: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_receipt_end: Option<u64>,
    /// A long or multi-line message is saved here and `text` is a one-line pointer to it. Agents fold a long
    /// paste into a placeholder such as `[Pasted text #4]`, which can never match the composer check, so the
    /// message used to sit unsent in the input box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_text: Option<PathBuf>,
}

/// Longest message the queue takes; a longer one has to be saved elsewhere and pointed at.
pub const MAX_TEXT: usize = 16 * 1024;

/// Longest message typed into a composer as it is; anything longer, or with a line break, goes by file.
const TYPED_LIMIT: usize = 200;

/// The one-line pointer to a saved long message. It stays under `TYPED_LIMIT` (it is typed into the composer and
/// matched there): the quoted start of the message gets what the note and the path leave, up to 60 characters.
/// A path too long even for the bare note gets a shorter note; one too long for that is refused, before anything
/// is stored, rather than typing an oversized line.
fn pointer(text: &str, file: &Path) -> Res<String> {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let path = file.display();
    let notes = [format!("… (full text: {path}; read it first)"), format!("… (full text: {path})")];
    let Some(note) = notes.into_iter().find(|n| n.chars().count() + 1 < TYPED_LIMIT) else {
        return Err(format!("The path to the saved message is too long to point at from the input box: {path}"));
    };
    let room = (TYPED_LIMIT - 1 - note.chars().count()).min(60);
    let head: String = first.chars().take(room).collect();
    Ok(format!("{head}{note}"))
}

/// Where a long message is saved, relative to its conversation's inbox: `<id>.md` as before for an id of up to 24
/// characters; a longer id gets a short name (its first 16 characters and a hash of the whole) in `full/`, so the
/// path, and with it the pointer, stays short (`pointer`). Ids cannot contain `/`, so nothing in `full/` can be
/// another message's `<id>.md`. Read back through `Input::full_text`.
fn body_file(id: &str) -> PathBuf {
    if id.len() <= 24 {
        return PathBuf::from(format!("{id}.md"));
    }
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    Path::new("full").join(format!("{}-{hash:016x}.md", &id[..16]))
}

/// What the sender wrote, whether it was typed or saved to a file.
pub fn original_text(input: &Input) -> Res<String> {
    match &input.full_text {
        Some(file) => fs::read_to_string(file).map_err(|e| format!("message file {}: {e}", file.display())),
        None => Ok(input.text.clone()),
    }
}

fn directory(home: &Path, agent: &str) -> Res<PathBuf> {
    if !crate::agent::is_safe_name(agent) {
        return Err("invalid conversation name".into());
    }
    Ok(home.join("inbox").join(agent))
}
fn path(home: &Path, agent: &str, id: &str) -> Res<PathBuf> {
    if id.is_empty()
        || id.len() > 80
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return Err("message id must contain 1-80 letters, digits, underscores or hyphens".into());
    }
    Ok(directory(home, agent)?.join(format!("{id}.json")))
}
fn lock(dir: &Path) -> Res<File> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    crate::platform::set_mode(dir, 0o700).map_err(|e| e.to_string())?;
    crate::agent::lock_in(dir)
}
fn read(path: &Path) -> Res<Input> {
    let data = crate::app_session::read_bounded_record(path, 64 * 1024, "input record too large").map_err(|e| e.to_string())?;
    serde_json::from_slice(&data).map_err(|e| e.to_string())
}
fn save(path: &Path, input: &Input) -> Res<()> {
    write_atomic(
        path,
        &serde_json::to_string(input).map_err(|e| e.to_string())?,
    )
}
fn matches(input: &Input, agent: &Agent) -> bool {
    same_conversation(input, agent) && agent.pane_id.as_deref() == Some(input.pane.as_str())
}

fn pane_pid(tmux: &Tmux, pane: &str) -> Res<u32> {
    let out = tmux.run(["display-message", "-p", "-t", pane, "#{pane_pid}"])?;
    out.parse::<u32>().ok().filter(|&pid| pid > 0).ok_or_else(|| format!("tmux could not identify the process in pane {pane}"))
}

pub fn enqueue(
    home: &Path,
    agent: &Agent,
    id: &str,
    text: &str,
    expires_at: Option<u64>,
    stop_file: Option<&Path>,
) -> Res<Input> {
    enqueue_input(home, agent, id, text, expires_at, stop_file, None)
}

/// A task introduction may already have a receipt even when the membership index was not saved.
/// Check matching historical IDs under the same inbox lock used to create a new receipt.
pub fn enqueue_introduction(home: &Path, agent: &Agent, task_id: &str, text: &str) -> Res<Input> {
    let prefix = format!("goal-{task_id}-");
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let id = format!("{prefix}{}", stamp.as_nanos());
    enqueue_input(home, agent, &id, text, None, None, Some(&prefix))
}

fn previous_introduction(dir: &Path, prefix: &str, agent: &Agent, startup_pane_pid: Option<u32>, text: &str) -> Res<Option<Input>> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        let Some(id) = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".json")) else { continue };
        if !id.starts_with(prefix) { continue; }
        let old = read(&p)?;
        if old.id == id && same_conversation(&old, agent) && old.startup_pane_pid == startup_pane_pid
            && original_text(&old).is_ok_and(|t| t == text) && old.expires_at.is_none() && old.stop_file.is_none()
        {
            return Ok(Some(old));
        }
    }
    Ok(None)
}

fn enqueue_input(home: &Path, agent: &Agent, id: &str, text: &str, expires_at: Option<u64>,
                 stop_file: Option<&Path>, introduction_prefix: Option<&str>) -> Res<Input> {
    if !matches!(agent.kind, Kind::Codex | Kind::Claude) {
        return Err("queued input currently supports Codex and Claude conversations".into());
    }
    if !matches!(
        agent.status,
        Status::Running | Status::Idle | Status::NeedsReply
    ) {
        return Err("conversation cannot receive queued input in its current state".into());
    }
    if text.trim().is_empty()
        || text.len() > MAX_TEXT
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(
            "message must be nonempty text, at most 16 KiB, without terminal control characters"
                .into(),
        );
    }
    let session_id = agent.session_id.as_ref().filter(|id| !id.is_empty()).cloned();
    let pane = agent.pane_id.clone().ok_or("conversation has no pane")?;
    let startup_pane_pid = if session_id.is_none() {
        let tmux = Tmux::from_env();
        if agent.kind != Kind::Codex || agent.status != Status::Idle || !crate::bridge::codex_welcome(&tmux, &pane) {
            return Err("conversation has no native session yet".into());
        }
        Some(pane_pid(&tmux, &pane)?)
    } else {
        None
    };
    if stop_file.is_some_and(|p| !p.is_absolute()) {
        return Err("stop file must be absolute".into());
    }
    let dest = path(home, &agent.name, id)?;
    let dir = dest.parent().unwrap();
    let _lock = lock(dir)?;
    if let Some(prefix) = introduction_prefix
        && let Some(old) = previous_introduction(dir, prefix, agent, startup_pane_pid, text)?
    {
        return Ok(old);
    }
    if dest.exists() {
        let old = read(&dest)?;
        return if matches(&old, agent)
            && old.startup_pane_pid == startup_pane_pid
            && original_text(&old)? == text
            && old.expires_at == expires_at
            && old.stop_file.as_deref() == stop_file
        {
            Ok(old)
        } else {
            Err("message id already belongs to different input".into())
        };
    }
    let (typed, full_text) = if text.contains('\n') || text.chars().count() > TYPED_LIMIT {
        let file = dir.join(body_file(id));
        // The pointer first: a path too long to point at stores nothing.
        let pointer = pointer(text, &file)?;
        // Never replace a body another message points at (a hash collision, or a file left behind).
        if file.exists() && fs::read_to_string(&file).ok().as_deref() != Some(text) {
            return Err(format!("{} already holds another message; nothing was queued", file.display()));
        }
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create {} failed: {e}", parent.display()))?;
        }
        write_atomic(&file, text)?;
        (pointer, Some(file))
    } else {
        (text.to_string(), None)
    };
    let transcript = session_id.as_deref().and_then(|id| transcript_path(agent.kind, id));
    let transcript_offset = transcript
        .as_ref()
        .and_then(|p| p.metadata().ok())
        .map_or(0, |m| m.len());
    let input = Input {
        id: id.into(),
        agent: agent.name.clone(),
        session_id,
        startup_pane_pid,
        pane,
        cwd: agent.cwd.clone(),
        agent_created_at: agent.created_at,
        created_at: now_secs(),
        queued_at_ns: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64,
        text: typed,
        phase: Phase::Queued,
        reason: None,
        queue_wait: None,
        expires_at,
        stop_file: stop_file.map(Path::to_path_buf),
        transcript,
        transcript_offset,
        transcript_scanned: transcript_offset,
        native_receipt_end: None,
        full_text,
    };
    save(&dest, &input)?;
    Ok(input)
}

/// Public list projection: never expose native transcript locations or full message bodies.
#[derive(Clone, Debug, Serialize)]
pub struct ReceiptSummary {
    pub id: String,
    pub summary: String,
    pub created_at: u64,
    pub phase: Phase,
}

impl From<Input> for ReceiptSummary {
    fn from(input: Input) -> Self {
        let text = original_text(&input).unwrap_or_else(|_| input.text.clone());
        let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut summary: String = compact.chars().take(120).collect();
        if compact.chars().count() > 120 { summary.push('…'); }
        Self { id: input.id, summary, created_at: input.created_at, phase: input.phase }
    }
}

fn current_conversation(home: &Path, name: &str) -> Res<Agent> {
    directory(home, name)?;
    let data = fs::read(home.join("agents").join(format!("{name}.json")))
        .map_err(|_| "conversation no longer exists".to_string())?;
    serde_json::from_slice(&data).map_err(|e| e.to_string())
}

fn same_agent(input: &Input, agent: &Agent) -> bool {
    input.agent == agent.name && input.agent_created_at == agent.created_at && input.cwd == agent.cwd
}

// Agent deletion preserves inbox history. Resume preserves the native session but can change pane.
fn same_conversation(input: &Input, agent: &Agent) -> bool {
    same_agent(input, agent) && input.session_id == agent.session_id
}

fn visible_receipt(input: &Input, agent: &Agent) -> bool {
    visible_with_pid(input, agent, || pane_pid(&Tmux::from_env(), &input.pane).ok())
}

fn visible_with_pid(input: &Input, agent: &Agent, pid: impl FnOnce() -> Option<u32>) -> bool {
    same_conversation(input, agent) && (input.session_id.is_some()
        || (agent.pane_id.as_deref() == Some(input.pane.as_str())
            && input.startup_pane_pid.is_some_and(|expected| pid() == Some(expected))))
}

/// The unsent messages of `agent`'s current conversation, `None` when there are none. `pane_pid`: its pane's
/// process, from the status query (a welcome-screen message belongs to that process only). The delivery worker
/// checks the front of the FIFO; a legacy FIFO can be in ID order, so the age is the earliest creation time across
/// the queue.
pub fn queued(home: &Path, agent: &Agent, pane_pid: Option<i32>) -> Res<Option<Queued>> {
    let mut count = 0;
    let mut oldest = u64::MAX;
    let mut first: Option<Input> = None;
    scan_inputs(home, &agent.name, |_, input| {
        if input.phase == Phase::Queued
            && visible_with_pid(&input, agent, || pane_pid.and_then(|pid| u32::try_from(pid).ok()))
        {
            count += 1;
            oldest = oldest.min(input.created_at);
            if first.as_ref().is_none_or(|head| fifo_key(&input) < fifo_key(head)) {
                first = Some(input);
            }
        }
    })?;
    Ok(first.map(|input| Queued { count, oldest, reason: input.queue_wait.unwrap_or(QueueWait::Unchecked) }))
}

/// Records why the delivery worker held `input`, writing only when the reason changed.
fn note_wait(dest: &Path, input: &mut Input, why: QueueWait) -> Res<()> {
    if input.queue_wait != Some(why) {
        input.queue_wait = Some(why);
        save(dest, input)?;
    }
    Ok(())
}

/// Recent receipts for the current conversation, newest first; no transcript access.
pub fn recent(home: &Path, name: &str) -> Res<Vec<ReceiptSummary>> {
    let agent = current_conversation(home, name)?;
    let mut rows: Vec<Input> = inputs(home, name)?.into_iter().map(|(_, row)| row)
        .filter(|row| visible_receipt(row, &agent)).collect();
    rows.sort_by(|a, b| {
        let time = |row: &Input| if row.queued_at_ns == 0 {
            row.created_at.saturating_mul(1_000_000_000)
        } else { row.queued_at_ns };
        (time(b), &b.id).cmp(&(time(a), &a.id))
    });
    Ok(rows.into_iter().take(30).map(ReceiptSummary::from).collect())
}

/// Desktop cancellation is scoped to the currently visible conversation identity.
pub fn cancel_current(home: &Path, name: &str, id: &str) -> Res<ReceiptSummary> {
    cancel_checked(home, name, id, |input| {
        if visible_receipt(input, &current_conversation(home, name)?) {
            Ok(())
        } else {
            Err("message belongs to an earlier conversation".into())
        }
    }).map(ReceiptSummary::from)
}

pub fn receipt(home: &Path, agent: &str, id: &str) -> Res<Input> {
    read(&path(home, agent, id)?)
}

pub fn cancel(home: &Path, agent: &str, id: &str) -> Res<Input> {
    cancel_checked(home, agent, id, |_| Ok(()))
}

fn cancel_checked(home: &Path, agent: &str, id: &str, check: impl FnOnce(&Input) -> Res<()>) -> Res<Input> {
    let dest = path(home, agent, id)?;
    let _lock = lock(dest.parent().unwrap())?;
    let mut input = read(&dest)?;
    check(&input)?;
    if input.phase != Phase::Queued {
        return Err("only an unsent queued message can be cancelled".into());
    }
    input.phase = Phase::Cancelled;
    input.queue_wait = None;
    save(&dest, &input)?;
    Ok(input)
}

/// A conservative adapter: unfamiliar screens and nonempty/multiline drafts remain queued.
/// It never clears the composer or types an approval response.
/// Where the agent's own footer starts under its input box: Codex's model line, the rule Claude draws under the box.
/// From there down the lines are the agent's status. They change between versions and wrap in a narrow pane, so
/// nothing below is read; a draft's further lines sit above it.
fn footer_starts(line: &str) -> bool {
    let s = line.trim();
    s.starts_with("GPT-")
        || s.starts_with("gpt-")
        || s.contains("? for shortcuts")
        || s.starts_with("enter/esc")
        || s.starts_with("⏵⏵")
        || (!s.is_empty() && s.chars().all(|c| c == '─'))
}

/// A screen line as text and, per character, whether it is drawn dim. `capture-pane -e` keeps the colour
/// sequences; a line captured without them comes back unchanged and never dim.
fn styled(line: &str) -> Vec<(char, bool)> {
    let mut out = Vec::new();
    let mut dim = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push((c, dim));
            continue;
        }
        if chars.next() != Some('[') {
            continue;
        }
        let sequence: String = chars.by_ref().take_while(|c| !('@'..='~').contains(c)).collect();
        // Only `m` sequences reach here from capture-pane. 38/48 take a colour whose numbers are not attributes.
        let mut codes = sequence.split(';');
        while let Some(code) = codes.next() {
            match code {
                "" | "0" | "22" => dim = false,
                "2" => dim = true,
                "38" | "48" => {
                    let skip = if codes.next() == Some("2") { 3 } else { 1 };
                    codes.by_ref().take(skip).for_each(drop);
                }
                _ => (),
            }
        }
    }
    out
}

/// The input box's first line and the prompt mark it starts with: the last line on screen that starts with one.
/// Codex drew `›` and from its "← for agents" footer draws `»`; its earlier messages in the scrollback still start
/// with `›`, so knowing only `›` took an old message above for the box, read it as a draft, and every queued
/// message waited for good.
fn composer_line(kind: Kind, lines: &[&str]) -> Option<(usize, char)> {
    let marks: &[char] = match kind {
        Kind::Codex => &['›', '»'],
        Kind::Claude => &['❯'],
        _ => return None,
    };
    lines.iter().enumerate().rev().find_map(|(at, line)| {
        let first = line.trim_start().chars().next()?;
        marks.contains(&first).then_some((at, first))
    })
}

pub fn composer_empty(kind: Kind, screen: &str) -> bool {
    composer_empty_at(kind, screen, None)
}

/// Where tmux has the pane's cursor: column and row of the visible screen.
pub fn cursor(tmux: &Tmux, pane: &str) -> Option<(usize, usize)> {
    let out = tmux.run(["display-message", "-p", "-t", pane, "#{cursor_x} #{cursor_y}"]).ok()?;
    let (x, y) = out.trim().split_once(' ')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

/// `composer_empty`, also given the pane's cursor. With colour turned off (`NO_COLOR=1`, seen on the Mac mini
/// 11-23) Claude's suggested next message is not drawn dim, so it looked like a draft and queued messages
/// waited forever. With an empty box Claude keeps the cursor at the start of the suggestion; typed text leaves it
/// after the text. That is only consulted when the screen carries no colour at all.
pub fn composer_empty_at(kind: Kind, screen: &str, cursor: Option<(usize, usize)>) -> bool {
    let styled: Vec<Vec<(char, bool)>> = screen.lines().map(styled).collect();
    let plain: Vec<String> = styled.iter().map(|line| line.iter().map(|(c, _)| c).collect()).collect();
    let lines: Vec<&str> = plain.iter().map(String::as_str).collect();
    let Some((at, marker)) = composer_line(kind, &lines) else {
        return false;
    };
    let prompt = lines[at].trim().strip_prefix(marker).unwrap().trim();
    // Dim text in the box is the agent's own: Codex's placeholder, or the next message Claude suggests.
    let typed = styled[at].iter().skip_while(|(c, _)| *c != marker).skip(1).any(|(c, dim)| !c.is_whitespace() && !dim);
    let start = lines[at].chars().take_while(|c| *c != marker).count() + 2;
    let suggestion_without_colour = kind == Kind::Claude && !screen.contains('\x1b') && cursor == Some((start, at));
    let blank = !typed || suggestion_without_colour || (kind == Kind::Codex && prompt == "Ask Codex to do anything");
    blank
        && lines[at + 1..]
            .iter()
            .take_while(|line| !footer_starts(line))
            .all(|line| line.trim().is_empty())
}

// Within a displayed line, preserve all visible word boundaries and runs of spaces.
// A terminal can expand a literal tab in the input to the next tab stop.
fn rendered_prefix<'a>(mut expected: &'a str, mut line: &str) -> Option<&'a str> {
    while !line.is_empty() {
        if let Some(rest) = expected.strip_prefix(line) {
            return Some(rest);
        }
        let (before_tab, _) = expected.split_once('\t')?;
        line = line.strip_prefix(before_tab)?;
        expected = &expected[before_tab.len()..];
        let next_text = expected.trim_start_matches([' ', '\t']);
        let gap = &expected[..expected.len() - next_text.len()];
        let next_display = line.trim_start_matches([' ', '\t']);
        let shown = &line[..line.len() - next_display.len()];
        let max_width: usize = gap.bytes().map(|b| if b == b'\t' { 8 } else { 1 }).sum();
        if shown != gap && !(shown.bytes().all(|b| b == b' ') && (gap.len()..=max_width).contains(&shown.len())) {
            return None;
        }
        expected = next_text;
        line = next_display;
    }
    Some(expected)
}

pub fn composer_contains(kind: Kind, screen: &str, expected: &str) -> bool {
    let lines: Vec<_> = screen.lines().collect();
    let Some((at, marker)) = composer_line(kind, &lines) else {
        return false;
    };
    let mut rest = expected.trim();
    for (n, line) in lines[at..].iter().take_while(|line| !footer_starts(line)).enumerate() {
        let text = if n == 0 { line.trim_start().strip_prefix(marker).unwrap() } else { line };
        // TUI layouts can insert a line break and a left margin even inside a word.
        let Some(next) = rendered_prefix(rest, text.trim()) else { return false };
        rest = next.trim_start();
    }
    rest.is_empty()
}
fn current_target(input: &Input, tmux: &Tmux) -> Res<bool> {
    let Some(agent) = crate::agent::load(&input.agent)? else {
        return Ok(false);
    };
    if !matches(input, &agent) {
        return Ok(false);
    }
    let status = agent.effective_status(&tmux.known_panes()?);
    if let Some(pid) = input.startup_pane_pid {
        return Ok(agent.kind == Kind::Codex && matches!(status, Status::Starting | Status::Idle)
            && pane_pid(tmux, &input.pane)? == pid);
    }
    Ok(matches!(status, Status::Running | Status::Idle | Status::NeedsReply))
}

fn fifo_key(input: &Input) -> (u64, &str) {
    (input.queued_at_ns, &input.id)
}

fn inputs(home: &Path, name: &str) -> Res<Vec<(PathBuf, Input)>> {
    let mut found = Vec::new();
    scan_inputs(home, name, |path, input| found.push((path, input)))?;
    found.sort_by(|a, b| fifo_key(&a.1).cmp(&fifo_key(&b.1)));
    Ok(found)
}

/// Every message file of `name`'s inbox, in no particular order.
fn scan_inputs(home: &Path, name: &str, mut visit: impl FnMut(PathBuf, Input)) -> Res<()> {
    let dir = directory(home, name)?;
    if !dir.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let p = entry.map_err(|e| e.to_string())?.path();
        // Hidden files are not messages: macOS writes `._*` sidecars beside files on some volumes, and reading one
        // as a message failed the whole scan, stalling delivery.
        let hidden = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'));
        if !hidden && p.extension().is_some_and(|e| e == "json") {
            let input = read(&p)?;
            visit(p, input);
        }
    }
    Ok(())
}

/// Bind welcome-screen messages to the real native ID as soon as it appears in the same Codex process.
/// The pump needs this for the next message in line, and the submit hook can arrive before the next pump tick.
fn bind_startup_inputs(history: &mut [(PathBuf, Input)], agent: &Agent, tmux: &Tmux) -> Res<Option<u32>> {
    let Some(pane) = agent.pane_id.as_deref().filter(|_| agent.kind == Kind::Codex) else {
        return Ok(None);
    };
    let on_pane = |row: &Input| row.startup_pane_pid.is_some() && row.pane == pane && same_agent(row, agent);
    if !history.iter().any(|(_, row)| on_pane(row)) || !tmux.known_panes()?.get(pane).is_some_and(|info| !info.dead) {
        return Ok(None);
    }
    let pid = pane_pid(tmux, pane)?;
    if let Some(id) = agent.session_id.as_deref() {
        let transcript = transcript_path(agent.kind, id);
        for (dest, row) in history {
            if on_pane(row) && row.startup_pane_pid == Some(pid) {
                row.session_id = Some(id.to_string());
                row.startup_pane_pid = None;
                // This was a new native session. A submitted first prompt can be confirmed from the start of its log.
                row.transcript = transcript.clone();
                save(dest, row)?;
            }
        }
    }
    Ok(Some(pid))
}

/// Called with desktop keyboard writes serialized by the PTY owner. At most one message per tick.
pub fn pump_one(home: &Path, agents: &[Agent], tmux: &Tmux) -> Res<()> {
    pump_one_with_input_lock(home, agents, tmux, |_, send| send())
}

/// Keep history and receipt scanning outside the desktop input lock. The lock covers
/// the final composer check through submission, so a draft cannot race a paste.
pub fn pump_one_with_input_lock(
    home: &Path,
    agents: &[Agent],
    tmux: &Tmux,
    serialize: impl FnMut(&str, &mut dyn FnMut() -> Res<()>) -> Res<()>,
) -> Res<()> {
    InboxPump::default().tick(home, agents, tmux, serialize)
}

// BC Agents replaces receipt files atomically, changing the directory. A periodic scan also picks up in-place edits.
const QUIET_RECHECK: Duration = Duration::from_secs(60);

/// A desktop watcher remembers settled inboxes and rotates among conversations ready for delivery.
#[derive(Default)]
pub struct InboxPump {
    quiet: HashMap<PathBuf, (FileStamp, Instant)>,
    last_served: Option<String>,
}

impl InboxPump {
    pub fn tick(
        &mut self,
        home: &Path,
        agents: &[Agent],
        tmux: &Tmux,
        mut serialize: impl FnMut(&str, &mut dyn FnMut() -> Res<()>) -> Res<()>,
    ) -> Res<()> {
        self.quiet.retain(|_, (_, checked)| checked.elapsed() < QUIET_RECHECK);
        let start = self.last_served.as_ref()
            .and_then(|name| agents.iter().position(|a| &a.name == name))
            .map_or(0, |index| index + 1);
        let mut first_error = None;
        for agent in agents[start..].iter().chain(&agents[..start]) {
            match self.visit(home, agent, tmux, &mut serialize) {
                Ok(true) => {
                    self.last_served = Some(agent.name.clone());
                    break;
                }
                Ok(false) => {}
                Err(error) => {
                    first_error.get_or_insert_with(|| format!("{}: {error}", agent.name));
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn visit(
        &mut self,
        home: &Path,
        agent: &Agent,
        tmux: &Tmux,
        serialize: &mut impl FnMut(&str, &mut dyn FnMut() -> Res<()>) -> Res<()>,
    ) -> Res<bool> {
        let dir = directory(home, &agent.name)?;
        let current = match FileStamp::read(&dir) {
            Ok(stamp) => stamp,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.quiet.remove(&dir);
                return Ok(false);
            }
            Err(e) => return Err(e.to_string()),
        };
        if self.quiet.get(&dir).is_some_and(|(stamp, _)| *stamp == current) {
            return Ok(false);
        }
        self.quiet.remove(&dir);
        let _lock = lock(&dir)?;
        let before_scan = FileStamp::read(&dir).map_err(|e| e.to_string())?;
        let mut history = inputs(home, &agent.name)?;
        if history.iter().all(|(_, row)| matches!(row.phase, Phase::Received | Phase::Cancelled | Phase::Unknown)) {
            // A folder changed moments ago may change again without a new stamp (a coarse file system clock); it is
            // scanned again next tick until its last change is old enough for the stamp to show the next one.
            if !before_scan.may_hide_changes(std::time::SystemTime::now()) {
                self.quiet.insert(dir, (before_scan, Instant::now()));
            }
            return Ok(false);
        }
        let startup_pid = bind_startup_inputs(&mut history, agent, tmux)?;
        let waiting_for_session = history.iter().any(|(_, row)| {
            row.startup_pane_pid.is_some() && row.startup_pane_pid == startup_pid && row.phase == Phase::Written && matches(row, agent)
        });
        let awaiting: std::collections::HashSet<String> = history.iter()
            .filter(|(_, row)| row.phase == Phase::Written && matches(row, agent))
            .map(|(_, row)| row.text.trim().to_owned()).collect();
        for index in 0..history.len() {
            let row = &history[index].1;
            let reconcile = row.phase == Phase::Received && row.native_receipt_end.is_none()
                && awaiting.contains(row.text.trim()) && matches(row, agent);
            if !matches!(row.phase, Phase::Written | Phase::Queued | Phase::Delivering) && !reconcile {
                continue;
            }
            let (dest, mut input) = history[index].clone();
            if (input.phase == Phase::Written || (input.phase == Phase::Received && input.native_receipt_end.is_none())) && matches(&input, agent) {
                let previous = input.transcript_scanned;
                match native_received(&mut input, &history) {
                    Ok(true) => {
                        input.phase = Phase::Received;
                        save(&dest, &input)?;
                    }
                    Ok(false) if previous != input.transcript_scanned => save(&dest, &input)?,
                    Ok(false) => (),
                    Err(_) if input.phase == Phase::Received => {
                        // A lost log cannot revoke a native hook receipt.
                    }
                    Err(error) => {
                        input.phase = Phase::Unknown;
                        input.reason = Some(error);
                        save(&dest, &input)?;
                    }
                }
            }
            history[index].1 = input.clone();
            if input.phase == Phase::Delivering {
                input.phase = Phase::Unknown;
                input.reason = Some(
                    "delivery interrupted; inspect the original conversation before retrying"
                        .into(),
                );
                save(&dest, &input)?;
            }
            if input.phase != Phase::Queued {
                continue;
            }
            if input.expires_at.is_some_and(|end| now_secs() >= end)
                || input.stop_file.as_ref().is_some_and(|p| p.exists())
            {
                input.phase = Phase::Cancelled;
                input.queue_wait = None;
                input.reason = Some("message stopped or deadline reached".into());
                save(&dest, &input)?;
                continue;
            }
            let startup = input.session_id.is_none();
            let same_startup = input.startup_pane_pid.is_some() && input.startup_pane_pid == startup_pid;
            let same_target = matches(&input, agent);
            if !same_target && agent.session_id.is_none()
                && current_conversation(home, &input.agent).is_ok_and(|current| matches(&input, &current))
            {
                // A native hook can bind the input after the watcher took its agent snapshot.
                break;
            }
            if !same_target || (startup && !same_startup) {
                input.phase = Phase::Cancelled;
                input.queue_wait = None;
                input.reason = Some("conversation identity changed".into());
                save(&dest, &input)?;
                continue;
            }
            if startup && waiting_for_session {
                note_wait(&dest, &mut input, QueueWait::Session)?;
                break;
            }
            let wait = match agent.status {
                Status::NeedsApproval => Some(QueueWait::Approval),
                Status::Exited => Some(QueueWait::Exited),
                Status::Starting if !startup => Some(QueueWait::Starting),
                _ => None,
            };
            if let Some(wait) = wait {
                note_wait(&dest, &mut input, wait)?;
                break;
            }
            let pane = input.pane.clone();
            let mut entered = false;
            let result = serialize(&pane, &mut || {
                entered = true;
                let screen = tmux.run(["capture-pane", "-e", "-p", "-t", &input.pane])?;
                if !composer_empty_at(agent.kind, &screen, cursor(tmux, &input.pane)) {
                    return note_wait(&dest, &mut input, QueueWait::Composer);
                }
                if startup && !crate::bridge::codex_welcome(tmux, &input.pane) {
                    return note_wait(&dest, &mut input, QueueWait::Welcome);
                }
                if !current_target(&input, tmux)? {
                    return note_wait(&dest, &mut input, QueueWait::Target);
                }
                // Persist before any bytes: a crash/ambiguous send can never cause an automatic retry.
                if input.expires_at.is_some_and(|end| now_secs() >= end)
                    || input.stop_file.as_ref().is_some_and(|p| p.exists())
                {
                    return Ok(());
                }
                input.phase = Phase::Delivering;
                input.queue_wait = None;
                save(&dest, &input)?;
                let buffer = format!("bca-input-{}", input.id);
                let result = (|| {
                    tmux.paste(&input.pane, &buffer, &input.text)?;
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    let screen = tmux.run(["capture-pane", "-J", "-p", "-t", &input.pane])?;
                    if input.expires_at.is_some_and(|end| now_secs() >= end)
                        || input.stop_file.as_ref().is_some_and(|p| p.exists())
                        || !current_target(&input, tmux)?
                        || !composer_contains(agent.kind, &screen, &input.text)
                    {
                        return Err(
                            "composer changed after paste; input not submitted, inspect original pane"
                                .into(),
                        );
                    }
                    // An identical prompt may have arrived while this one was queued.
                    // Only native events after this submission can acknowledge it.
                    if let Some(path) = &input.transcript {
                        if let Ok(metadata) = path.metadata() {
                            input.transcript_offset = metadata.len();
                            input.transcript_scanned = metadata.len();
                        } else {
                            // Without a trustworthy cursor, wait for the submit hook.
                            input.transcript = None;
                        }
                    }
                    tmux.run(["send-keys", "-t", &input.pane, "Enter"])?;
                    Ok::<_, String>(())
                })();
                input.phase = if result.is_ok() {
                    Phase::Written
                } else {
                    Phase::Unknown
                };
                input.reason = result.err();
                save(&dest, &input)?;
                Ok(())
            });
            if let Err(error) = result {
                if input.phase == Phase::Queued {
                    note_wait(&dest, &mut input, QueueWait::Unavailable)?;
                }
                return Err(error);
            }
            if input.phase == Phase::Queued {
                if !entered {
                    // The desktop input gate deferred the send: the pane is taking other keystrokes.
                    note_wait(&dest, &mut input, QueueWait::InputBusy)?;
                }
                // This pane has a draft or is no longer ready. Leave its messages in order
                // and let another conversation receive a message on this tick.
                break;
            }
            return Ok(true);
        }
        Ok(false)
    }
}

fn find_transcript(dir: &Path, suffix: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if entry.file_type().ok()?.is_dir() {
            if let Some(found) = find_transcript(&entry.path(), suffix, depth - 1) {
                return Some(found);
            }
        } else if entry.file_name().to_string_lossy().ends_with(suffix) {
            return Some(entry.path());
        }
    }
    None
}
fn transcript_path(kind: Kind, session: &str) -> Option<PathBuf> {
    // An isolated agent's transcript is in its mounted folder on the host (`sandbox`).
    if let Some(found) = crate::sandbox::find_transcript(&crate::agent::bca_home(), kind.as_str(), session) {
        return Some(found);
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    match kind {
        Kind::Codex => find_transcript(
            &std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"))
                .join("sessions"),
            &format!("-{session}.jsonl"),
            6,
        ),
        Kind::Claude => find_transcript(
            &home.join(".claude/projects"),
            &format!("{session}.jsonl"),
            3,
        ),
        _ => None,
    }
}

/// Confirm only this message in this native log, after its submission offset. No whole-history scan.
fn native_received(input: &mut Input, history: &[(PathBuf, Input)]) -> Res<bool> {
    let Some(path) = &input.transcript else {
        return Ok(false);
    };
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    // Hooks and transcript rows describe the same submissions. Reserve one transcript
    // row for every attempted identical send, including hook-confirmed and ambiguous
    // sends, rather than letting each Written record consume the same native row.
    let mut attempts: Vec<&Input> = history.iter().map(|(_, row)| row)
        .filter(|row| row.agent == input.agent
            && row.session_id == input.session_id
            && row.cwd == input.cwd
            && row.agent_created_at == input.agent_created_at
            && row.text.trim() == input.text.trim()
            && matches!(row.phase, Phase::Delivering | Phase::Written | Phase::Received | Phase::Unknown)
            && !(row.id != input.id && row.phase == Phase::Received
                && row.native_receipt_end.is_some_and(|end| end <= input.transcript_offset)))
        .collect();
    attempts.sort_by(|a, b| (a.transcript_offset, &a.id).cmp(&(b.transcript_offset, &b.id)));
    let earliest = attempts.first().map_or(input.transcript_offset, |row| row.transcript_offset);
    if len < input.transcript_offset { return Ok(false); }
    // Recover a legacy hook receipt only from its own non-overlapping historical
    // window. A USER after the next identical submission cannot identify the old
    // hook, and must not be silently spent on it. The fixed end also makes a
    // failed bounded recovery a one-time read while the live log keeps growing.
    let recovery_end = if input.phase == Phase::Received {
        if attempts.iter().any(|row| row.id != input.id && row.transcript_offset == input.transcript_offset) {
            return Ok(false);
        }
        attempts.iter().filter(|row| row.transcript_offset > input.transcript_offset)
            .map(|row| row.transcript_offset).min()
            .map(|next| next.min(input.transcript_offset.saturating_add(2 * 1024 * 1024)))
    } else { None };
    let end = recovery_end.unwrap_or(len).min(len);
    if end == input.transcript_scanned { return Ok(false); }
    let start = if recovery_end.is_some() { input.transcript_offset }
        else { earliest.max(end.saturating_sub(2 * 1024 * 1024)) };
    file.seek(SeekFrom::Start(start))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(end.saturating_sub(start))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    input.transcript_scanned = end;
    let mut position = start;
    let mut events = Vec::new();
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let event_start = position;
        position += line.len() as u64;
        // An incomplete JSONL row may still be extended by the native writer.
        if !line.ends_with(b"\n") || (event_start == start && start > earliest) { continue; }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let message = if value["type"] == "response_item" && value["payload"]["type"] == "message" {
            &value["payload"]
        } else if value["type"] == "user" {
            &value["message"]
        } else {
            continue;
        };
        if message["role"] != "user" {
            continue;
        }
        let content = &message["content"];
        let plain = content.as_str().map(str::to_string).unwrap_or_else(|| {
            content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["type"] == "input_text" || p["type"] == "text")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
        if plain.trim() == input.text.trim()
            && attempts.get(events.len()).is_some_and(|row| event_start >= row.transcript_offset)
        {
            events.push(position);
        }
    }
    let rank = attempts.iter().position(|row| row.id == input.id);
    if let Some(end) = rank.and_then(|rank| events.get(rank)).copied() {
        if input.phase == Phase::Received || events.len() == attempts.len() {
            input.native_receipt_end = Some(end);
            return Ok(true);
        }
    }
    Ok(false)
}

/// A native UserPromptSubmit hook confirms receipt; writing bytes alone does not.
pub fn acknowledge(home: &Path, agent: &Agent, prompt: &str) -> Res<()> {
    let dir = directory(home, &agent.name)?;
    if !dir.exists() {
        return Ok(());
    }
    let _lock = lock(&dir)?;
    let mut history = inputs(home, &agent.name)?;
    bind_startup_inputs(&mut history, agent, &Tmux::from_env())?;
    let mut written = history.iter().enumerate().filter(|(_, (_, row))| {
        matches(row, agent) && row.phase == Phase::Written && row.text.trim() == prompt.trim()
    });
    let Some((index, _)) = written.next() else { return Ok(()) };
    if written.next().is_some() { return Ok(()); }

    // A hook and its transcript row are two observations of the same submission.
    // Resolve earlier hook receipts before giving this text to the pending input.
    for i in 0..history.len() {
        let (dest, old) = &history[i];
        if !same_conversation(old, agent) || old.text.trim() != prompt.trim()
            || old.phase != Phase::Received || old.native_receipt_end.is_some() {
            continue;
        }
        let mut reconciled = old.clone();
        if native_received(&mut reconciled, &history).unwrap_or(false) {
            save(dest, &reconciled)?;
            history[i].1 = reconciled;
        }
    }
    let candidate = &history[index].1;
    if history.iter().any(|(_, row)| row.id != candidate.id
        && same_conversation(row, agent) && row.text.trim() == prompt.trim()
        && matches!(row.phase, Phase::Delivering | Phase::Written | Phase::Received | Phase::Unknown)
        && !(row.phase == Phase::Received && row.native_receipt_end.is_some_and(|end| end <= candidate.transcript_offset))) {
        return Ok(());
    }
    let (dest, input) = &mut history[index];
    input.phase = Phase::Received;
    input.reason = None;
    save(dest, input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_sidecar_is_not_read_as_a_message() {
        let home = std::env::temp_dir().join(format!("bca-inbox-hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = directory(&home, "claude-a").unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        // What macOS writes beside a file on some volumes: not JSON at all.
        std::fs::write(dir.join("._ask-1.json"), [0u8, 5, 22, 7, 0, 2]).unwrap();
        assert!(inputs(&home, "claude-a").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_inbox_is_always_a_folder_inside_inbox() {
        let home = Path::new("/home/someone/.bca");
        assert_eq!(directory(home, "claude-x.y").unwrap(), home.join("inbox/claude-x.y"));
        // `..` would be <BCA_HOME> itself, `.` the inbox folder that holds every conversation's.
        for bad in [".", "..", "../agents", ".hidden", "a/b", ""] {
            assert!(directory(home, bad).is_err(), "{bad:?}");
            assert!(path(home, bad, "receipt-1").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_pointer_fits_the_typed_limit() {
        let long = format!("Please review the release notes for 0.4.12 and check every link. {}", "detail ".repeat(100));
        let file = Path::new("/Users/someone/.bca/app/inbox/codex-nalu-dev/full/tell-13549-1796106239871254000.md");
        let p = pointer(&long, file).unwrap();
        assert!(p.chars().count() < TYPED_LIMIT, "{} characters: {p}", p.chars().count());
        assert!(p.starts_with("Please review") && p.contains(&*file.to_string_lossy()), "{p}");
        assert!(p.ends_with("; read it first)"));
        // The reviewer's case: a 178-character path still fits, with the shorter note if needed.
        let deep = PathBuf::from(format!("/Users/someone/{}/inbox/codex-nalu-dev/{}.md", "x".repeat(78), "y".repeat(60)));
        assert_eq!(deep.to_string_lossy().chars().count(), 178);
        let p = pointer(&long, &deep).unwrap();
        assert!(p.chars().count() < TYPED_LIMIT && p.contains(&*deep.to_string_lossy()), "{} characters: {p}", p.chars().count());
        // A path no note can fit is refused rather than stored oversized.
        let too_deep = PathBuf::from(format!("/{}.md", "z".repeat(200)));
        assert!(pointer(&long, &too_deep).is_err());
    }

    #[test]
    fn long_ids_get_short_body_files_of_their_own() {
        assert_eq!(body_file("long"), PathBuf::from("long.md"));
        let id = format!("tell-{}", "9".repeat(75));
        let file = body_file(&id);
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(file.starts_with("full") && name.len() <= 37 && name.starts_with(&id[..16]), "{}", file.display());
        assert_ne!(file, body_file(&format!("tell-{}8", "9".repeat(74))), "ids sharing a start get different files");
        // A shortened name is itself a valid id; its own body is `<that>.md` beside `full/`, never inside it.
        let as_id = name.trim_end_matches(".md");
        assert_ne!(body_file(as_id), file);
    }

    /// Moves a folder's last change into the past, as if nothing had touched it for a while.
    fn settle(dir: &Path) {
        File::open(dir).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(60)).unwrap();
    }

    #[test]

    #[cfg_attr(windows, ignore = "sets folder times through a read-only handle")]
    fn a_stamp_is_trusted_only_once_its_last_change_is_a_clock_tick_old() {
        let dir = std::env::temp_dir().join(format!("bca-stamp-age-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.json"), "{}").unwrap();
        // Measured from the folder's own time, not this process's clock: a coarse file system (FAT's two seconds)
        // or a paused runner can make the stamp already old when the test reads the clock.
        let fresh = FileStamp::read(&dir).unwrap();
        let changed = fs::metadata(&dir).unwrap().modified().unwrap();
        assert!(fresh.may_hide_changes(changed));
        assert!(fresh.may_hide_changes(changed + Duration::from_secs(1)));
        assert!(!fresh.may_hide_changes(changed + Duration::from_secs(5)));
        assert!(!fresh.may_hide_changes(changed - Duration::from_secs(5)), "stamped well ahead of the clock");
        settle(&dir);
        assert!(!FileStamp::read(&dir).unwrap().may_hide_changes(std::time::SystemTime::now()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_receipt_written_in_the_same_clock_tick_as_the_scan_is_not_missed() {
        let home = std::env::temp_dir().join(format!("bca-pump-same-tick-{}", std::process::id()));
        let dir = home.join("inbox/demo");
        fs::create_dir_all(&dir).unwrap();
        let agent: Agent = serde_json::from_value(serde_json::json!({
            "name":"demo", "kind":"codex", "command":"codex", "status":"idle", "status_since":1,
            "cwd":"/work", "created_at":1, "session_id":"s", "pane_id":"%1"
        })).unwrap();
        let mut row: Input = serde_json::from_value(serde_json::json!({
            "id":"one", "agent":"demo", "session_id":"s", "pane":"%1", "cwd":"/work",
            "agent_created_at":1, "created_at":1, "text":"fixture", "phase":"received"
        })).unwrap();
        save(&dir.join("one.json"), &row).unwrap();
        let mut pump = InboxPump::default();
        let tmux = Tmux::from_env();
        pump.tick(&home, std::slice::from_ref(&agent), &tmux, |_, _| panic!("expired input reached a pane")).unwrap();
        row.id = "two".into();
        row.phase = Phase::Queued;
        row.expires_at = Some(1);
        save(&dir.join("two.json"), &row).unwrap();
        // What a coarse clock does to a write right after the scan: the folder's stamp is the one already seen.
        if let Some((stamp, _)) = pump.quiet.get_mut(&dir) {
            *stamp = FileStamp::read(&dir).unwrap();
        }
        pump.tick(&home, std::slice::from_ref(&agent), &tmux, |_, _| panic!("expired input reached a pane")).unwrap();
        assert_eq!(receipt(&home, "demo", "two").unwrap().phase, Phase::Cancelled);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]

    #[cfg_attr(windows, ignore = "sets folder times through a read-only handle")]
    fn quiet_history_wakes_for_changed_receipts_and_a_bad_inbox_is_isolated() {
        let home = std::env::temp_dir().join(format!("bca-pump-wakeup-{}", std::process::id()));
        let dir = home.join("inbox/demo");
        fs::create_dir_all(&dir).unwrap();
        let agent: Agent = serde_json::from_value(serde_json::json!({
            "name":"demo", "kind":"codex", "command":"codex", "status":"idle", "status_since":1,
            "cwd":"/work", "created_at":1, "session_id":"s", "pane_id":"%1"
        })).unwrap();
        let mut row: Input = serde_json::from_value(serde_json::json!({
            "id":"one", "agent":"demo", "session_id":"s", "pane":"%1", "cwd":"/work",
            "agent_created_at":1, "created_at":1, "text":"fixture", "phase":"received"
        })).unwrap();
        let dest = dir.join("one.json");
        save(&dest, &row).unwrap();
        drop(lock(&dir).unwrap()); // The pump's lock file, which its first look at the folder would add.
        settle(&dir);
        let mut pump = InboxPump::default();
        let tmux = Tmux::from_env();
        let tick = |pump: &mut InboxPump, agents: &[Agent]| pump.tick(&home, agents, &tmux, |_, _| panic!("expired input reached a pane"));
        tick(&mut pump, std::slice::from_ref(&agent)).unwrap();
        let checked = pump.quiet[&dir].1;
        tick(&mut pump, std::slice::from_ref(&agent)).unwrap();
        assert_eq!(pump.quiet[&dir].1, checked);

        let broken = Agent { name: "broken".into(), ..agent.clone() };
        let other_dir = home.join("inbox/broken");
        fs::create_dir_all(&other_dir).unwrap();
        fs::write(other_dir.join("bad.json"), "[").unwrap();
        row.id = "two".into();
        row.phase = Phase::Queued;
        row.expires_at = Some(1);
        save(&dir.join("two.json"), &row).unwrap();
        let error = tick(&mut pump, &[broken, agent.clone()]).unwrap_err();
        assert!(error.contains("broken"));
        assert_eq!(receipt(&home, "demo", "two").unwrap().phase, Phase::Cancelled);

        settle(&dir);
        tick(&mut pump, std::slice::from_ref(&agent)).unwrap();
        let mut interrupted = read(&dest).unwrap();
        interrupted.phase = Phase::Delivering;
        fs::write(&dest, serde_json::to_vec(&interrupted).unwrap()).unwrap();
        pump.quiet.get_mut(&dir).unwrap().1 = Instant::now() - QUIET_RECHECK;
        tick(&mut pump, &[agent]).unwrap();
        assert_eq!(read(&dest).unwrap().phase, Phase::Unknown);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn native_receipts_reserve_old_attempts_and_require_complete_bounded_evidence() {
        let root = std::env::temp_dir().join(format!("bca-native-receipts-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let log = root.join("native.jsonl");
        // Legacy records lack queued_at_ns and scan cursor; defaults remain readable.
        let mut old: Input = serde_json::from_value(serde_json::json!({
            "id":"old", "agent":"demo", "session_id":"s", "pane":"%1", "cwd":"/work",
            "agent_created_at":1, "created_at":1, "text":"again", "phase":"received",
            "reason":null, "transcript":log, "transcript_offset":0
        })).unwrap();
        let event = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"again\"}}\n";
        fs::write(&log, event).unwrap();
        let mut next = old.clone();
        next.id = "next".into();
        next.phase = Phase::Written;
        next.transcript_offset = event.len() as u64;
        // A previous hook-confirmed attempt still reserves its delayed native row.
        fs::write(&log, format!("{event}{event}")).unwrap();
        let history = vec![(PathBuf::new(), old.clone()), (PathBuf::new(), next.clone())];
        assert!(native_received(&mut next, &history).unwrap());
        let mut uncertain = old.clone();
        uncertain.phase = Phase::Unknown;
        fs::write(&log, event).unwrap();
        next.transcript_scanned = 0;
        let uncertain_history = vec![(PathBuf::new(), uncertain), (PathBuf::new(), next.clone())];
        assert!(!native_received(&mut next, &uncertain_history).unwrap());
        fs::write(&log, format!("{event}{event}")).unwrap();
        // A foreign session and different text never reserve this conversation's evidence.
        let mut foreign = old.clone();
        foreign.session_id = Some("other".into());
        let mut different = old.clone();
        different.text = "different".into();
        let history = vec![(PathBuf::new(), next.clone()), (PathBuf::new(), foreign), (PathBuf::new(), different)];
        next.transcript_scanned = 0;
        assert!(native_received(&mut next, &history).unwrap());
        // Partial rows are not receipts; completing the same row is observed later.
        fs::write(&log, event.trim_end()).unwrap();
        old.transcript_scanned = 0;
        let history = vec![(PathBuf::new(), old.clone())];
        assert!(!native_received(&mut old, &history).unwrap());
        fs::write(&log, event).unwrap();
        assert!(native_received(&mut old, &history).unwrap());
        // Rotation/truncation cannot move an old submission's cursor backwards.
        next.transcript_scanned = u64::MAX;
        fs::write(&log, "").unwrap();
        assert!(!native_received(&mut next, &history).unwrap());
        // An empty oversized suffix cannot masquerade as receipt evidence.
        let file = File::create(&log).unwrap();
        file.set_len(2 * 1024 * 1024 + 1).unwrap();
        old.transcript_scanned = 0;
        assert!(!native_received(&mut old, &history).unwrap());
        // A unique submission still finds its row in the bounded tail of a huge log.
        use std::io::Write;
        writeln!(fs::OpenOptions::new().append(true).open(&log).unwrap()).unwrap();
        write!(fs::OpenOptions::new().append(true).open(&log).unwrap(), "{event}").unwrap();
        old.transcript_scanned = 0;
        old.phase = Phase::Written;
        let history = vec![(PathBuf::new(), old.clone())];
        assert!(native_received(&mut old, &history).unwrap());
        assert_eq!(old.native_receipt_end, Some(log.metadata().unwrap().len()));
        // A known consumed event, however old, does not reserve new evidence.
        old.phase = Phase::Received;
        next.transcript_offset = log.metadata().unwrap().len();
        next.transcript_scanned = 0;
        write!(fs::OpenOptions::new().append(true).open(&log).unwrap(), "{event}").unwrap();
        let history = vec![(PathBuf::new(), old), (PathBuf::new(), next.clone())];
        assert!(native_received(&mut next, &history).unwrap());
        // A bounded tail can start inside a Chinese UTF-8 code point. Receipt
        // positions must still use original bytes, not replacement-character text.
        let mut unicode_log = format!("{}\n{event}", serde_json::json!({
            "type":"assistant", "content":"汉".repeat(800_000)
        }));
        let start = unicode_log.len() - 2 * 1024 * 1024;
        if std::str::from_utf8(&unicode_log.as_bytes()[start..]).is_ok() {
            unicode_log.insert(unicode_log.len() - 1, ' ');
        }
        let start = unicode_log.len() - 2 * 1024 * 1024;
        assert!(std::str::from_utf8(&unicode_log.as_bytes()[start..]).is_err());
        fs::write(&log, &unicode_log).unwrap();
        next.transcript_offset = 0;
        next.transcript_scanned = 0;
        next.native_receipt_end = None;
        let history = vec![(PathBuf::new(), next.clone())];
        assert!(native_received(&mut next, &history).unwrap());
        assert_eq!(next.native_receipt_end, Some(unicode_log.len() as u64));
        fs::remove_file(&log).unwrap();
        assert!(native_received(&mut next, &history).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn legacy_hook_recovery_uses_its_own_bounded_history_before_new_submission() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("bca-legacy-recovery-{}", std::process::id()));
        let agent: Agent = serde_json::from_value(serde_json::json!({
            "name":"demo", "kind":"codex", "command":"codex", "status":"idle", "status_since":1,
            "cwd":"/work", "created_at":1, "session_id":"s", "pane_id":"%1"
        })).unwrap();
        let event = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"again\"}}\n";
        for has_old_user in [false, true] {
            let home = root.join(if has_old_user { "with-old" } else { "without-old" });
            fs::create_dir_all(home.join("inbox/demo")).unwrap();
            let log = home.join("native.jsonl");
            fs::write(&log, if has_old_user { event } else { "" }).unwrap();
            let mut file = fs::OpenOptions::new().append(true).open(&log).unwrap();
            writeln!(file, "{}", serde_json::json!({"type":"assistant","content":"x".repeat(2 * 1024 * 1024 + 100)})).unwrap();
            let new_offset = log.metadata().unwrap().len();
            write!(file, "{event}").unwrap();
            let old: Input = serde_json::from_value(serde_json::json!({
                "id":"old", "agent":"demo", "session_id":"s", "pane":"%1", "cwd":"/work",
                "agent_created_at":1, "created_at":1, "text":"again", "phase":"received",
                "reason":null, "transcript":log, "transcript_offset":0
            })).unwrap();
            let mut new = old.clone();
            new.id = "new".into();
            new.phase = Phase::Written;
            new.queued_at_ns = 2;
            new.transcript_offset = new_offset;
            new.transcript_scanned = new_offset;
            save(&path(&home, "demo", "old").unwrap(), &old).unwrap();
            save(&path(&home, "demo", "new").unwrap(), &new).unwrap();
            pump_one(&home, std::slice::from_ref(&agent), &Tmux::from_env()).unwrap();
            let old = receipt(&home, "demo", "old").unwrap();
            let new = receipt(&home, "demo", "new").unwrap();
            assert_eq!(old.phase, Phase::Received);
            assert_eq!(old.native_receipt_end, has_old_user.then_some(event.len() as u64));
            assert_eq!(new.phase, if has_old_user { Phase::Received } else { Phase::Written });
            let old_bytes = fs::read(path(&home, "demo", "old").unwrap()).unwrap();
            // Growing unrelated live output does not repeat recovery of a fixed old window.
            writeln!(file, "{{\"type\":\"assistant\"}}").unwrap();
            pump_one(&home, std::slice::from_ref(&agent), &Tmux::from_env()).unwrap();
            acknowledge(&home, &agent, "again").unwrap();
            assert_eq!(fs::read(path(&home, "demo", "old").unwrap()).unwrap(), old_bytes);
            assert_eq!(receipt(&home, "demo", "new").unwrap().phase, new.phase);
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn completed_legacy_history_is_not_reconciled_without_pending_input() {
        let root = std::env::temp_dir().join(format!("bca-completed-history-{}", std::process::id()));
        let dir = root.join("inbox/demo");
        fs::create_dir_all(&dir).unwrap();
        let log = root.join("native.jsonl");
        fs::write(&log, "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"old prompt\"}}\n").unwrap();
        let agent: Agent = serde_json::from_value(serde_json::json!({
            "name":"demo", "kind":"codex", "command":"codex", "status":"idle", "status_since":1,
            "cwd":"/work", "created_at":1, "session_id":"s", "pane_id":"%1"
        })).unwrap();
        let legacy = serde_json::json!({
            "id":"old", "agent":"demo", "session_id":"s", "pane":"%1", "cwd":"/work",
            "agent_created_at":1, "created_at":1, "text":"old prompt", "phase":"received",
            "reason":null, "transcript":log, "transcript_offset":0, "legacy_extra":"preserve bytes"
        }).to_string();
        let rows: Vec<String> = (0..71).map(|n| {
            let mut row: serde_json::Value = serde_json::from_str(&legacy).unwrap();
            row["id"] = serde_json::json!(format!("old{n}"));
            row.to_string()
        }).collect();
        for (n, row) in rows.iter().enumerate() { fs::write(dir.join(format!("old{n}.json")), row).unwrap(); }
        pump_one(&root, std::slice::from_ref(&agent), &Tmux::from_env()).unwrap();
        acknowledge(&root, &agent, "old prompt").unwrap();
        for (n, row) in rows.iter().enumerate() {
            assert_eq!(&fs::read_to_string(dir.join(format!("old{n}.json"))).unwrap(), row);
        }
        // Corrupt queue data propagates as an error instead of inventing a receipt.
        fs::write(dir.join("broken.json"), "{").unwrap();
        assert!(acknowledge(&root, &agent, "old prompt").is_err());
        assert!(pump_one(&root, std::slice::from_ref(&agent), &Tmux::from_env()).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn recent_is_bounded_private_and_scoped_to_current_identity() {
        let home = std::env::temp_dir().join(format!("bca-recent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("agents")).unwrap();
        let agent: Agent = serde_json::from_value(serde_json::json!({
            "name":"demo", "kind":"codex", "command":"codex", "status":"idle", "status_since":10, "cwd":"/work", "created_at":10,
            "session_id":"session", "pane_id":"%1"
        })).unwrap();
        fs::write(home.join("agents/demo.json"), serde_json::to_vec(&agent).unwrap()).unwrap();
        for n in 0..35 {
            let mut row = enqueue(&home, &agent, &format!("m{n:02}"), &"中文 long\n".repeat(100), None, None).unwrap();
            row.created_at = 100 + n;
            row.queued_at_ns = if n % 2 == 0 { 0 } else { (100 + n) * 1_000_000_000 };
            save(&path(&home, "demo", &row.id).unwrap(), &row).unwrap();
        }
        let rows = recent(&home, "demo").unwrap();
        assert_eq!(rows.len(), 30);
        assert_eq!(rows[0].id, "m34");
        assert_eq!(rows[29].id, "m05");
        assert_eq!(rows[0].summary.chars().count(), 121);
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 4);
        assert!(json.get("text").is_none() && json.get("transcript").is_none());
        assert_eq!(cancel_current(&home, "demo", "m34").unwrap().phase, Phase::Cancelled);
        assert!(cancel_current(&home, "demo", "m34").is_err());
        let mut resumed = agent.clone();
        resumed.pane_id = Some("%2".into());
        fs::write(home.join("agents/demo.json"), serde_json::to_vec(&resumed).unwrap()).unwrap();
        assert_eq!(recent(&home, "demo").unwrap().len(), 30);
        resumed.session_id = Some("new-native-session".into());
        fs::write(home.join("agents/demo.json"), serde_json::to_vec(&resumed).unwrap()).unwrap();
        assert!(recent(&home, "demo").unwrap().is_empty());
        assert!(cancel_current(&home, "demo", "m33").is_err());
        // The CLI single-message lookup remains available for explicit history inspection.
        assert_eq!(original_text(&receipt(&home, "demo", "m33").unwrap()).unwrap(), "中文 long\n".repeat(100));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_long_message_is_typed_as_one_short_line_pointing_at_its_file() {
        // 11-23: a project lead's long message showed up as `❯ [Pasted text #4]` and was never submitted.
        let home = std::env::temp_dir().join(format!("bca-long-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let agent: Agent = serde_json::from_value(serde_json::json!({
            "name":"demo", "kind":"claude", "command":"claude", "status":"idle", "status_since":10, "cwd":"/work", "created_at":10,
            "session_id":"session", "pane_id":"%1"
        })).unwrap();
        let long = format!("(forwarded by the lead) key point first\n{}", "detail ".repeat(300));
        let row = enqueue(&home, &agent, "long", &long, None, None).unwrap();
        assert!(!row.text.contains('\n') && row.text.chars().count() < 200, "{}", row.text);
        assert!(row.text.starts_with("(forwarded by the lead) key point first…") && row.text.contains("long.md"), "{}", row.text);
        assert_eq!(original_text(&row).unwrap(), long);
        // Re-sending the same id and text is the same message, not a conflict.
        assert_eq!(enqueue(&home, &agent, "long", &long, None, None).unwrap().text, row.text);
        assert!(enqueue(&home, &agent, "long", "something else", None, None).is_err());
        let screen = format!("❯ {}\n───\n  ⏵⏵ bypass permissions on", row.text);
        assert!(composer_contains(Kind::Claude, &screen, &row.text));
        let short = enqueue(&home, &agent, "short", "(forwarded by the lead) tell me when tested", None, None).unwrap();
        assert_eq!((short.text.as_str(), short.full_text.is_none()), ("(forwarded by the lead) tell me when tested", true));
        fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn codex_with_the_agents_footer_marks_its_box_with_a_double_angle() {
        // Captured with `capture-pane -e` from Codex with the "← for agents" footer (2026-11-29): an earlier
        // message in the scrollback starts with `›`, the empty box with `»` and a dim placeholder.
        let screen = "\x1b[1;2m› \x1b[0mreview these fixes for the other session\n\n\x1b[2m• \x1b[0mSent all 11 findings.\n\n\
            \x1b[1m»\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n\
            \x20 GPT-6.2-Sol ultra · ~/Desktop/Workspace/nalu-dev · Review code · Main [default]\n\
            \x20 \x1b[1m←\x1b[0m for agents · \x1b[1m?\x1b[0m for shortcuts      ⚠ 1 warning · \x1b[1mf2\x1b[0m to view\n";
        assert!(composer_empty(Kind::Codex, screen));
        let drafted = screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", "half-written reply");
        assert!(!composer_empty(Kind::Codex, &drafted));
        let pasted = "› review these fixes\n\n» Please recheck the two PRs\n\n  GPT-6.2-Sol ultra · Main\n  ← for agents · ? for shortcuts\n";
        assert!(composer_contains(Kind::Codex, pasted, "Please recheck the two PRs"));
        assert!(!composer_contains(Kind::Codex, pasted, "review these fixes"));
        // Claude does not take Codex's marks.
        assert!(!composer_empty(Kind::Claude, "» \n? for shortcuts"));
    }

    #[test]
    fn only_recognized_empty_composers_are_writable() {
        assert!(composer_empty(
            Kind::Codex,
            "Working\n› Ask Codex to do anything\n\nGPT-6\n? for shortcuts"
        ));
        assert!(composer_empty(
            Kind::Claude,
            "Working\n❯\n⏵⏵ bypass permissions on"
        ));
        // What the agents draw today (2026-11): Claude puts a rule under its input box, Codex a second footer line,
        // and a long model line wraps in a narrow pane.
        let rule = "─".repeat(40);
        assert!(composer_empty(
            Kind::Claude,
            &format!("⏺ At most 60 per minute.\n{rule}\n❯ \n{rule}\n  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 1 agent")
        ));
        assert!(composer_empty(
            Kind::Codex,
            "› Ask Codex to do anything\n\n  GPT-6.2-Sol xhigh · ~/work/a-long-folder-name-that-\n  wraps · title\n  ← for agents · ? for shortcuts      ⚠ 3 warnings · f2 to view"
        ));
        assert!(!composer_empty(Kind::Claude, &format!("{rule}\n❯ \n  second-line draft\n{rule}\n  ⏵⏵ bypass permissions on")));
        assert!(!composer_empty(Kind::Claude, &format!("{rule}\n❯ half-written\n{rule}\n  ⏵⏵ bypass permissions on")));
        assert!(composer_contains(
            Kind::Claude,
            &format!("{rule}\n❯ This task's goal, focus and checklist are in /h/goals/t-1.md. Read it before\n  you start\n{rule}\n  ⏵⏵ bypass permissions on"),
            "This task's goal, focus and checklist are in /h/goals/t-1.md. Read it before you start"
        ));
        assert!(!composer_contains(Kind::Claude, &format!("{rule}\n❯ something else\n{rule}\n  ⏵⏵ bypass"), "the message to send"));
        // Captured with colours: a suggested next message (Claude) and the placeholder (Codex) are drawn dim and
        // are not input; typed text is not dim, whatever colour it has.
        assert!(composer_empty(Kind::Claude, &format!("{rule}\n\x1b[39m❯\u{a0}\x1b[2mconfirm\x1b[0m\n{rule}\n  ⏵⏵ bypass permissions on")));
        assert!(composer_empty(Kind::Codex, "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  \x1b[2mGPT-6.2-Sol xhigh\x1b[0m"));
        assert!(!composer_empty(Kind::Claude, &format!("{rule}\n\x1b[39m❯\u{a0}confirm\x1b[0m\n{rule}\n  ⏵⏵ bypass permissions on")));
        assert!(!composer_empty(Kind::Claude, &format!("{rule}\n❯\u{a0}\x1b[38;2;200;200;200mhalf-written\x1b[0m\n{rule}")));
        assert!(!composer_empty(Kind::Claude, &format!("{rule}\n❯\u{a0}\x1b[2msuggestion\x1b[22m then typed\x1b[0m\n{rule}")));
        // NO_COLOR=1: the suggestion is plain text; the cursor at its start tells it from a draft.
        let plain = format!("{rule}\n❯\u{a0}continue\n{rule}\n  ⏵⏵ bypass permissions on");
        assert!(composer_empty_at(Kind::Claude, &plain, Some((2, 1))));
        assert!(!composer_empty_at(Kind::Claude, &plain, Some((10, 1))), "cursor after the text: a draft");
        assert!(!composer_empty_at(Kind::Claude, &plain, None));
        assert!(!composer_empty_at(Kind::Claude, &format!("{rule}\n❯\u{a0}continue\n  second line\n{rule}"), Some((2, 1))));
        // With colour on, a normal-coloured word stays a draft wherever the cursor is.
        assert!(!composer_empty_at(Kind::Claude, &format!("{rule}\n\x1b[39m❯\u{a0}confirm\x1b[0m\n{rule}"), Some((2, 1))));
        for screen in [
            "› my unfinished draft",
            "›\n  second line draft\nGPT-6",
            "permission required\n1. approve\n2. deny",
            "› Ask Codex to do anything\n  pasted second line",
        ] {
            assert!(!composer_empty(Kind::Codex, screen), "{screen}");
        }
    }

    #[test]
    fn pasted_text_keeps_visible_spacing_while_accepting_real_line_wraps() {
        let same = |visible: &str, expected: &str| composer_contains(Kind::Codex, &format!("› {visible}\nGPT-6"), expected);
        assert!(!same("Review the bluefile.", "Review the blue file."));
        assert!(!same("Review the blue file.", "Review the bluefile."));
        assert!(!same("two spaces", "two  spaces"));
        assert!(same("two  spaces", "two  spaces"));
        assert!(same("跨行的消息\n  也可核实", "跨行的消息也可核实"));
        assert!(same("first line\n  second line", "first line\nsecond line"));
        assert!(same("first    second", "first\tsecond"));
        assert!(!same("firstsecond", "first\tsecond"));
        assert!(!same("first    secondword", "first\tsecond word"));
    }
}
