//! Search what was said in each live agent's conversation (the user's messages and the agent's replies; tool calls
//! and their output are left out). Transcripts can be 100 MB (Codex), so each file's messages are kept in memory
//! and only the bytes written since the last search are read.

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Msg {
    pub user: bool,
    pub text: String,
}

#[derive(Default)]
struct FileIdx {
    /// Which file the offset is into (`file_key`) and when it last changed: a transcript replaced by another file,
    /// or rewritten in place, is read again from the start.
    file: Option<(FileKey, (i64, i64))>,
    offset: u64,
    msgs: Vec<Msg>,
    questions: PendingQuestions,
}

/// A question keeps its identity when other questions in the same call are answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingQuestion {
    pub id: String,
    pub title: String,
}

#[derive(Default)]
struct PendingQuestions {
    calls: Vec<QuestionCall>,
}

struct QuestionCall {
    id: String,
    tool: String,
    questions: Vec<Option<String>>,
    accepted: bool,
}

/// Whether an async question's receipt says plainly what happened, for the close path: `accepted` true (shown) or
/// false (declined), an `error` that is a non-empty string or object, or a `status` of "failed" or "error". Null,
/// false, empty or anything else ambiguous does not, and the question stays unknown.
fn async_receipt_settles(output: &Value) -> bool {
    let failed = match &output["error"] {
        Value::String(s) => !s.trim().is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => false,
    };
    output["accepted"].is_boolean() || failed || matches!(output["status"].as_str(), Some("failed" | "error"))
}

impl PendingQuestions {
    /// Whether `line` can change this projection: a question call, its response, or the explicit user answer
    /// envelope. Outputs dominate the transcript; ordinary work does not answer an async question.
    fn relevant(&self, line: &[u8]) -> bool {
        let mentions = |needle: &[u8]| memchr::memmem::find(line, needle).is_some();
        mentions(b"request_user_input")
            || mentions(b"send_user_message_question_reply")
            || (mentions(b"function_call_output") && self.calls.iter().any(|c| mentions(c.id.as_bytes())))
    }

    /// `observe` for the close path: a line that could change the projection but cannot be read is an error, where
    /// search just skips it. That is a line that is not JSON, a question call whose arguments are not, or a result
    /// for a question call that does not parse or, for an async one, does not say plainly what happened
    /// (`async_receipt_settles`).
    fn observe_strict(&mut self, line: &[u8]) -> Result<(), String> {
        if self.relevant(line) {
            let record = serde_json::from_slice::<Value>(line).map_err(|e| format!("a question event cannot be read: {e}"))?;
            let event = &record["payload"];
            if event["type"] == "function_call" && event["name"].as_str().is_some_and(|n| n.contains("request_user_input")) {
                let arguments = event["arguments"].as_str().and_then(|a| serde_json::from_str::<Value>(a).ok());
                if !arguments.is_some_and(|a| a["questions"].is_array()) {
                    return Err("a question call's arguments cannot be read".into());
                }
            }
            if event["type"] == "function_call_output"
                && let Some(call) = event["call_id"].as_str().and_then(|id| self.calls.iter().find(|c| c.id == id))
            {
                let output = match &event["output"] {
                    Value::String(raw) => {
                        serde_json::from_str::<Value>(raw).map_err(|e| format!("a question's result cannot be read: {e}"))?
                    }
                    value => value.clone(),
                };
                if call.tool == "request_user_input_async" && !async_receipt_settles(&output) {
                    return Err("a question's result says neither accepted, declined nor failed".into());
                }
            }
        }
        self.observe(line);
        Ok(())
    }

    /// For the close path: every question still open or not yet known to be shown (an async call with no result
    /// yet may be on screen any moment), not only the accepted ones search lists.
    fn blocking(&self) -> usize {
        self.calls.iter().map(|c| c.questions.iter().filter(|q| q.is_some()).count()).sum()
    }

    fn observe(&mut self, line: &[u8]) {
        if !self.relevant(line) {
            return;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else { return };
        if record["type"] != "response_item" { return }
        let event = &record["payload"];
        match event["type"].as_str() {
            Some("function_call") => {
                let tool = event["name"].as_str().unwrap_or_default().rsplit('.').next().unwrap_or_default();
                if !matches!(tool, "request_user_input_async" | "request_user_input") || event["status"] == "failed" { return }
                let Some(id) = event["call_id"].as_str().filter(|id| !id.is_empty()) else { return };
                let Some(arguments) = event["arguments"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()) else { return };
                let Some(items) = arguments["questions"].as_array() else { return };
                let questions: Vec<_> = items.iter().map(|q| {
                    q["title"].as_str().or_else(|| q["question"].as_str()).map(str::trim)
                        .filter(|s| !s.is_empty()).map(str::to_string)
                }).collect();
                if questions.iter().all(Option::is_none) || self.calls.iter().any(|c| c.id == id) { return }
                self.calls.push(QuestionCall { id: id.to_string(), tool: tool.to_string(), questions, accepted: tool == "request_user_input" });
            }
            Some("function_call_output") => {
                let Some(id) = event["call_id"].as_str() else { return };
                let output = match &event["output"] {
                    Value::String(raw) => serde_json::from_str::<Value>(raw).unwrap_or(Value::Null),
                    value => value.clone(),
                };
                // A synchronous result completes the request. Async acceptance only says the question was shown.
                self.calls.retain(|c| c.id != id || (c.tool == "request_user_input_async" && output["accepted"] == true));
                if let Some(call) = self.calls.iter_mut().find(|c| c.id == id) {
                    call.accepted = true;
                }
            }
            Some("message") if event["role"] == "user" => {
                let Some(content) = event["content"].as_array() else { return };
                for part in content {
                    let Some(text) = part["text"].as_str() else { continue };
                    let Some(body) = text.trim().strip_prefix("<send_user_message_question_reply>")
                        .and_then(|s| s.trim().strip_suffix("</send_user_message_question_reply>")) else { continue };
                    let Some(replies) = serde_json::from_str::<Value>(body.trim()).ok().and_then(|v| v.as_array().cloned()) else { continue };
                    for reply in replies {
                        let Some(key) = reply["questionItemId"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()) else { continue };
                        let (Some(tool), Some(id), Some(index)) = (key[0].as_str(), key[1].as_str(), key[2].as_u64()) else { continue };
                        if let Some(question) = self.calls.iter_mut().find(|c| c.id == id && c.tool == tool.rsplit('.').next().unwrap_or(tool))
                            .and_then(|c| c.questions.get_mut(index as usize))
                        {
                            *question = None;
                        }
                    }
                }
                self.calls.retain(|c| c.questions.iter().any(Option::is_some));
            }
            _ => {}
        }
    }

    fn items(&self) -> Vec<PendingQuestion> {
        self.calls.iter().filter(|c| c.accepted).flat_map(|call| {
            call.questions.iter().enumerate().filter_map(|(index, title)| {
                title.as_ref().map(|title| PendingQuestion {
                    id: serde_json::json!([call.tool, call.id, index]).to_string(),
                    title: title.clone(),
                })
            })
        }).collect()
    }
}

/// Messages per transcript, plus where each session's transcript was found.
#[derive(Default)]
pub struct SearchCache {
    files: Mutex<HashMap<PathBuf, FileIdx>>,
    paths: Mutex<HashMap<String, PathBuf>>,
}

#[derive(Clone, Serialize, Debug, PartialEq)]
pub struct Hit {
    pub agent: String,
    /// Messages that contain the query.
    pub count: usize,
    /// Around the newest match, on one line.
    pub snippet: String,
    /// The newest match was the user's own message.
    pub user: bool,
}

pub struct Session<'a> {
    pub agent: &'a str,
    pub kind: &'a str,
    pub session_id: &'a str,
}

/// The said text in one transcript line, whichever CLI wrote it: Claude (`message` of a user/assistant line),
/// Codex (`payload` of a `response_item` message), CodeBuddy (a `message` line itself), Kimi Code
/// (`message` of `context.append_message`).
pub fn said(line: &str) -> Option<Msg> {
    let d: Value = serde_json::from_str(line).ok()?;
    if d.get("isMeta").and_then(Value::as_bool) == Some(true) || d.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let ty = d.get("type").and_then(Value::as_str).unwrap_or("");
    let m = match ty {
        "response_item" => d.get("payload").filter(|p| p.get("type").and_then(Value::as_str) == Some("message"))?,
        "message" => &d,
        _ => d.get("message").filter(|m| m.is_object())?,
    };
    let user = match m.get("role").and_then(Value::as_str)? {
        "user" => true,
        "assistant" => false,
        _ => return None,
    };
    let parts: Vec<&str> = match m.get("content")? {
        Value::String(s) => vec![s.as_str()],
        Value::Array(items) => items
            .iter()
            .filter(|i| matches!(i.get("type").and_then(Value::as_str), Some("text" | "input_text" | "output_text")))
            .filter_map(|i| i.get("text").and_then(Value::as_str))
            .collect(),
        _ => return None,
    };
    // Injected context (system reminders, environment blocks, AGENTS.md) is not something anyone said.
    let text = parts
        .into_iter()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.starts_with('<') && !t.starts_with("# AGENTS.md"))
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(Msg { user, text })
}

/// Which file is at a path: device and inode, and on Windows (no inode through std) its creation time.
type FileKey = (u64, u64, (i64, i64));

fn file_key(meta: &std::fs::Metadata) -> (FileKey, (i64, i64)) {
    let (dev, ino, modified, created) = bca::platform::file_identity(meta);
    ((dev, ino, if cfg!(windows) { created } else { (0, 0) }), modified)
}

/// Open question tools in the transcript at `path`, read on its own (no offsets kept) one line at a time, so a large
/// transcript costs one line of memory, not the whole file. Or why that is not known: it could not be opened or read,
/// a question event cannot be read (`observe_strict`), its last event is still being written (no final newline), or
/// the file at `path` was replaced or changed by the time the scan ended (identity, length or times differ from when
/// it was opened, or more was read than it held then).
fn strict_questions(path: &Path) -> Result<usize, String> {
    strict_questions_with(path, &mut |_| {})
}

/// The longest line `strict_questions` holds in memory; a longer one makes the answer unknown.
const MAX_LINE: u64 = 16 << 20;

/// `strict_questions`, calling `after_line` with each line's number once it is parsed (tests change the file there).
fn strict_questions_with(path: &Path, after_line: &mut dyn FnMut(usize)) -> Result<usize, String> {
    use std::io::BufRead;
    let shown = path.display();
    let f = std::fs::File::open(path).map_err(|e| format!("{shown}: {e}"))?;
    let before = f.metadata().map_err(|e| format!("{shown}: {e}"))?;
    if !before.is_file() {
        return Err(format!("{shown} is not a file"));
    }
    let mut reader = std::io::BufReader::with_capacity(256 * 1024, f);
    let mut questions = PendingQuestions::default();
    let (mut line, mut read, mut n) = (Vec::new(), 0u64, 0usize);
    loop {
        line.clear();
        let got = Read::take(&mut reader, MAX_LINE + 1).read_until(b'\n', &mut line).map_err(|e| format!("{shown}: {e}"))?;
        if got == 0 {
            break;
        }
        if got as u64 > MAX_LINE {
            return Err(format!("{shown} has a line over {} MiB", MAX_LINE >> 20));
        }
        read += got as u64;
        if line.last() != Some(&b'\n') {
            return Err(format!("{shown} ends in an event still being written"));
        }
        let text = &line[..line.len() - 1];
        if !text.is_empty() {
            questions.observe_strict(text).map_err(|e| format!("{shown}: {e}"))?;
            after_line(n);
            n += 1;
        }
    }
    let after = std::fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    let id = |m: &std::fs::Metadata| (bca::platform::file_identity(m), m.len());
    if id(&before) != id(&after) || read != before.len() {
        return Err(format!("{shown} changed while it was read"));
    }
    Ok(questions.blocking())
}

/// For a close to free memory: unanswered question tools in this Codex session, from its whole transcript read now
/// (`strict_questions`), not the search cache or the watcher's copy. `Err` when that cannot be known for sure (no
/// transcript, a failed read, an event still being written, the file changing while read); an unknown answer stops
/// the close.
pub fn open_codex_questions_now(session_id: &str) -> Result<usize, String> {
    let path = transcript("codex", session_id).ok_or_else(|| format!("no transcript for {session_id}"))?;
    strict_questions(&path)
}

/// Read what was appended since `idx.offset`, up to the last complete line.
fn catch_up(path: &Path, idx: &mut FileIdx) {
    let Ok(mut f) = std::fs::File::open(path) else { return };
    let Ok(meta) = f.metadata() else { return };
    let len = meta.len();
    let (file, modified) = file_key(&meta);
    // Shorter, another file, or modified with nothing appended: not the file the offset was into.
    let replaced = idx.file.is_some_and(|(key, at)| key != file || (len == idx.offset && at != modified));
    if len < idx.offset || replaced {
        *idx = FileIdx::default();
    }
    idx.file = Some((file, modified));
    if len == idx.offset || f.seek(SeekFrom::Start(idx.offset)).is_err() {
        return;
    }
    let mut bytes = Vec::new();
    if f.read_to_end(&mut bytes).is_err() {
        return;
    }
    let Some(end) = memchr::memrchr(b'\n', &bytes) else { return };
    // Most of a transcript is tool calls and their output; every message carries a role, so only lines with one
    // are parsed (a few hundred of Codex's 6000).
    let role = memchr::memmem::Finder::new(b"\"role\"");
    let mut start = 0;
    for nl in memchr::memchr_iter(b'\n', &bytes[..=end]) {
        let line = &bytes[start..nl];
        start = nl + 1;
        idx.questions.observe(line);
        if role.find(line).is_some()
            && let Some(m) = std::str::from_utf8(line).ok().and_then(said)
        {
            idx.msgs.push(m);
        }
    }
    idx.offset += end as u64 + 1;
}

/// One line of text around byte range `at..at + len` of `text`.
pub fn snippet(text: &str, at: usize, len: usize) -> String {
    const BEFORE: usize = 16;
    const AFTER: usize = 60;
    let head: String = text[..at].chars().rev().take(BEFORE).collect::<Vec<_>>().into_iter().rev().collect();
    let tail: String = text[at + len..].chars().take(AFTER).collect();
    let mut out = String::new();
    if head.chars().count() == BEFORE && at > head.len() {
        out.push('…');
    }
    out.push_str(&head);
    out.push_str(&text[at..at + len]);
    out.push_str(&tail);
    if text.len() > at + len + tail.len() {
        out.push('…');
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// ASCII letters match either case; byte offsets stay those of the original text.
pub fn find(msgs: &[Msg], query: &str) -> Option<(usize, String, bool)> {
    let q = query.to_ascii_lowercase();
    let mut count = 0;
    let mut newest = None;
    for m in msgs.iter().rev() {
        if let Some(at) = m.text.to_ascii_lowercase().find(&q) {
            count += 1;
            if newest.is_none() {
                newest = Some((snippet(&m.text, at, q.len()), m.user));
            }
        }
    }
    newest.map(|(s, user)| (count, s, user))
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// `<root>/<any folder>/<file>`: Claude and CodeBuddy keep one folder per working directory.
fn in_subdir(root: &Path, file: &str) -> Option<PathBuf> {
    std::fs::read_dir(root).ok()?.flatten().map(|e| e.path().join(file)).find(|p| p.is_file())
}

fn find_codex(dir: &Path, suffix: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(found) = find_codex(&p, suffix) {
                return Some(found);
            }
        } else if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(suffix)) {
            return Some(p);
        }
    }
    None
}

fn transcript(kind: &str, sid: &str) -> Option<PathBuf> {
    // An isolated agent's transcript is in its mounted folder on the host.
    if let Some(found) = bca::sandbox::find_transcript(&bca::agent::bca_home(), kind, sid) {
        return Some(found);
    }
    match kind {
        "claude" => in_subdir(&home().join(".claude/projects"), &format!("{sid}.jsonl")),
        "codebuddy" => in_subdir(&home().join(".codebuddy/projects"), &format!("{sid}.jsonl")),
        "codex" => find_codex(&crate::limits::codex_sessions_dir(), &format!("-{sid}.jsonl")),
        "kimi" => {
            let root = std::env::var_os("KIMI_CODE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".kimi-code"));
            in_subdir(&root.join("sessions"), sid).map(|d| d.join("agents/main/wire.jsonl")).filter(|p| p.is_file())
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodexFileLink {
    pub label: String,
    pub target: String,
}

fn local_file_target(target: &str) -> bool {
    let local = target.strip_prefix("file://").unwrap_or(target);
    let scheme = local.find(':').is_some_and(|at| {
        local[..at].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    !target.is_empty() && !target.starts_with('#') && !scheme
}

fn markdown_links(text: &str, mut visit: impl FnMut(&str, &str)) {
    for line in text.lines() {
        for (at, _) in line.match_indices("](") {
            let Some(open) = line[..at].rfind('[') else { continue };
            if open > 0 && line.as_bytes()[open - 1] == b'!' {
                continue;
            }
            let label = &line[open + 1..at];
            if label.trim().is_empty() || label.chars().count() > 256 || label.contains(']') {
                continue;
            }
            let destination = &line[at + 2..];
            let target = if let Some(angle) = destination.strip_prefix('<') {
                let Some(end) = angle.find('>') else { continue };
                if !angle[end + 1..].starts_with(')') { continue }
                &angle[..end]
            } else {
                let mut depth = 0;
                let Some(end) = destination.char_indices().find_map(|(i, c)| {
                    if c == '(' { depth += 1; }
                    if c == ')' {
                        if depth == 0 { return Some(i) }
                        depth -= 1;
                    }
                    None
                }) else { continue };
                &destination[..end]
            };
            visit(label, target);
        }
    }
}

/// Web citations and bookmarks do not consume the bounded local file label slots. One label may name several
/// files (a reply with "PDF" under each of two résumés): each distinct file is kept, and the click offers them all.
fn file_link_labels(text: &str, labels: &mut Vec<CodexFileLink>) {
    markdown_links(text, |label, target| {
        if !local_file_target(target) || labels.iter().any(|link| link.label == label && link.target == target) { return }
        if labels.len() < 128 {
            labels.push(CodexFileLink { label: label.to_string(), target: target.to_string() });
        }
    });
}

/// Scan all recent links after collection: a label also used for a web page or bookmark could be either, so the
/// click stays with Codex.
fn reject_conflicting_file_labels(text: &str, labels: &mut [CodexFileLink]) {
    markdown_links(text, |label, target| {
        if local_file_target(target) { return }
        for existing in labels.iter_mut().filter(|link| link.label == label) { existing.target.clear(); }
    });
}

impl SearchCache {
    /// Read each transcript up to now, so the first search does not wait for 100 MB (run at start-up).
    pub fn warm(&self, sessions: &[Session]) {
        self.each(sessions, |_, _| {});
    }

    pub fn search(&self, sessions: &[Session], query: &str) -> Vec<Hit> {
        let query = query.trim();
        let mut hits = Vec::new();
        if query.is_empty() {
            return hits;
        }
        self.each(sessions, |s, idx| {
            if let Some((count, snippet, user)) = find(&idx.msgs, query) {
                hits.push(Hit { agent: s.agent.to_string(), count, snippet, user });
            }
        });
        hits
    }

    /// File labels from this Codex session's recent complete replies, including labels beyond the sidebar excerpt.
    pub fn codex_file_link_labels(&self, session: &Session<'_>) -> Vec<CodexFileLink> {
        if session.kind != "codex" {
            return Vec::new();
        }
        let mut labels = Vec::new();
        self.each(std::slice::from_ref(session), |_, idx| {
            for message in idx.msgs.iter().rev().filter(|m| !m.user).take(32) {
                file_link_labels(&message.text, &mut labels);
            }
            for message in idx.msgs.iter().rev().filter(|m| !m.user).take(32) {
                reject_conflicting_file_labels(&message.text, &mut labels);
            }
        });
        labels.retain(|link| local_file_target(&link.target));
        labels
    }

    /// Questions in these Codex sessions still waiting for an explicit answer, even while work continues.
    pub fn pending_questions(&self, sessions: &[Session<'_>]) -> HashMap<String, Vec<PendingQuestion>> {
        let mut pending = HashMap::new();
        self.each(sessions, |session, idx| {
            if session.kind == "codex" {
                let questions = idx.questions.items();
                if !questions.is_empty() { pending.insert(session.session_id.to_string(), questions); }
            }
        });
        pending
    }

    #[cfg(test)]
    fn questions_at(&self, path: &Path) -> usize {
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let idx = files.entry(path.to_path_buf()).or_default();
        catch_up(path, idx);
        idx.questions.items().len()
    }

    /// Each session's messages, caught up with its transcript.
    fn each(&self, sessions: &[Session], mut f: impl FnMut(&Session, &FileIdx)) {
        for s in sessions {
            let path = {
                let mut paths = self.paths.lock().unwrap_or_else(|e| e.into_inner());
                match paths.get(s.session_id) {
                    Some(p) => p.clone(),
                    None => match transcript(s.kind, s.session_id) {
                        Some(p) => {
                            paths.insert(s.session_id.to_string(), p.clone());
                            p
                        }
                        None => continue,
                    },
                }
            };
            let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
            let idx = files.entry(path.clone()).or_default();
            catch_up(&path, idx);
            f(s, idx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question_call(tool: &str, id: &str, questions: Value) -> String {
        serde_json::json!({"type":"response_item","payload":{"type":"function_call","name":tool,"call_id":id,"arguments":serde_json::json!({"questions":questions}).to_string()}}).to_string()
    }

    fn question_output(id: &str, output: Value) -> String {
        serde_json::json!({"type":"response_item","payload":{"type":"function_call_output","call_id":id,"output":output.to_string()}}).to_string()
    }

    fn question_answer(tool: &str, id: &str, indices: &[usize]) -> String {
        let replies: Vec<_> = indices.iter().map(|index| serde_json::json!({"answer":"chosen", "questionItemId":serde_json::json!([tool,id,index]).to_string()})).collect();
        serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":format!("<send_user_message_question_reply>\n{}\n</send_user_message_question_reply>",serde_json::to_string(&replies).unwrap())}]}}).to_string()
    }

    fn question_titles(questions: &[PendingQuestion]) -> Vec<&str> {
        questions.iter().map(|question| question.title.as_str()).collect()
    }

    fn asked(id: &str) -> String {
        format!(
            "{}\n{}\n",
            question_call("request_user_input_async", id, serde_json::json!([{"title":"Ship?"}])),
            question_output(id, serde_json::json!({"accepted":true}))
        )
    }

    /// The same length as `asked(id)`, with no question in it.
    fn quiet(id: &str) -> String {
        let filler = question_output(id, serde_json::json!({"output":"x"}));
        let pad = asked(id).len() - filler.len() - 1;
        format!("{}\n", question_output(id, serde_json::json!({"output":"x".repeat(1 + pad)})))
    }

    fn scratch(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn append(path: &Path, text: &str) {
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(path).unwrap(), text.as_bytes()).unwrap();
    }

    #[test]
    fn the_close_path_reads_open_questions_strictly() {
        let dir = scratch("strict-questions");
        let path = dir.join("rollout-x.jsonl");
        std::fs::write(&path, quiet("q")).unwrap();
        assert_eq!(strict_questions(&path), Ok(0));
        // A question tool accepted a moment later is seen on the next look, with no wait for any watcher.
        append(&path, &asked("r"));
        assert_eq!(strict_questions(&path), Ok(1));
        // An event still being written: unknown, not "none".
        append(&path, "{\"type\":\"resp");
        assert!(strict_questions(&path).is_err());
        // Unreadable: unknown.
        assert!(strict_questions(&dir.join("missing.jsonl")).is_err());
        assert!(strict_questions(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_question_appended_while_the_close_path_reads_is_unknown_not_none() {
        let dir = scratch("growing-transcript");
        let path = dir.join("rollout-g.jsonl");
        std::fs::write(&path, format!("{}{}{}", quiet("a"), quiet("b"), quiet("c"))).unwrap();
        let mut appended = false;
        let outcome = strict_questions_with(&path, &mut |n| {
            if n == 0 && !appended {
                appended = true;
                append(&path, &asked("late"));
            }
        });
        assert!(outcome.is_err(), "missed a question appended during the scan: {outcome:?}");
        assert_eq!(strict_questions(&path), Ok(1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_question_event_is_unknown_in_the_close_path() {
        let dir = scratch("damaged-question");
        let path = dir.join("rollout-d.jsonl");
        let whole = question_call("request_user_input", "s", serde_json::json!([{"question":"Ship?"}]));
        std::fs::write(&path, format!("{whole}\n")).unwrap();
        assert_eq!(strict_questions(&path), Ok(1));
        // Its closing delimiters lost, its newline still there.
        std::fs::write(&path, format!("{}\n", whole.trim_end_matches('}'))).unwrap();
        assert!(strict_questions(&path).is_err(), "a damaged question read as none");
        // A question call whose arguments cannot be read is unknown too.
        let bad_args = serde_json::json!({"type":"response_item","payload":{"type":"function_call","name":"request_user_input","call_id":"t","arguments":"{\"questions\": ["}}).to_string();
        std::fs::write(&path, format!("{bad_args}\n")).unwrap();
        assert!(strict_questions(&path).is_err());
        // Search stays lenient: the same damaged line is skipped there.
        let mut lenient = PendingQuestions::default();
        lenient.observe(whole.trim_end_matches('}').as_bytes());
        assert!(lenient.items().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_async_question_blocks_a_close_until_its_outcome_is_known() {
        let dir = scratch("question-receipt");
        let path = dir.join("rollout-a.jsonl");
        let call = question_call("request_user_input_async", "q", serde_json::json!([{"title":"Ship?"}]));
        let with = |ack: Option<String>| {
            std::fs::write(&path, format!("{call}\n{}", ack.map(|a| format!("{a}\n")).unwrap_or_default())).unwrap();
            strict_questions(&path)
        };
        assert_eq!(with(Some(question_output("q", serde_json::json!({"accepted":true})))), Ok(1), "accepted: open");
        assert_eq!(with(Some(question_output("q", serde_json::json!({"accepted":false})))), Ok(0), "declined");
        assert_eq!(with(Some(question_output("q", serde_json::json!({"error":"unavailable"})))), Ok(0), "tool failure");
        // Not acknowledged yet: the question may be on screen any moment, so it blocks.
        assert!(with(None).is_ok_and(|n| n > 0), "no acknowledgement counted as no question");
        // An acknowledgement whose own JSON is cut short, inside an otherwise valid line: unknown.
        let cut = serde_json::json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"q","output":"{\"accepted\": tr"}}).to_string();
        assert!(with(Some(cut)).is_err(), "a malformed acknowledgement read as none");
        // One that says nothing recognisable: unknown as well.
        assert!(with(Some(question_output("q", serde_json::json!({"shown":"maybe"})))).is_err());
        // A failure only counts when it says so: a non-empty error, or a failed status.
        assert_eq!(with(Some(question_output("q", serde_json::json!({"error":{"code":"unavailable"}})))), Ok(0));
        assert_eq!(with(Some(question_output("q", serde_json::json!({"status":"failed"})))), Ok(0));
        for ambiguous in [
            serde_json::json!({"status":"pending","error":null}),
            serde_json::json!({"error":false}),
            serde_json::json!({"error":""}),
            serde_json::json!({"error":{}}),
            serde_json::json!({"error":[]}),
            serde_json::json!({"error":0}),
            serde_json::json!({"accepted":null}),
            serde_json::json!({"status":"pending"}),
        ] {
            assert!(with(Some(question_output("q", ambiguous.clone()))).is_err(), "{ambiguous} cleared the question");
        }
        // Search keeps counting only questions known to be shown.
        let mut lenient = PendingQuestions::default();
        lenient.observe(call.as_bytes());
        assert!(lenient.items().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_too_long_to_hold_is_unknown() {
        let dir = scratch("long-line");
        let path = dir.join("rollout-l.jsonl");
        let long = question_output("work", serde_json::json!({"output":"x".repeat(MAX_LINE as usize)}));
        std::fs::write(&path, format!("{}{long}\n", quiet("q"))).unwrap();
        assert!(strict_questions(&path).unwrap_err().contains("MiB"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_replaced_transcript_is_read_again_from_the_start() {
        let dir = scratch("replaced-transcript");
        let path = dir.join("rollout-y.jsonl");
        std::fs::write(&path, quiet("q")).unwrap();
        let cache = SearchCache::default();
        assert_eq!(cache.questions_at(&path), 0);
        // Replaced by a file of exactly the same length that does hold a question.
        let next = dir.join("next.jsonl");
        std::fs::write(&next, asked("q")).unwrap();
        assert_eq!(std::fs::metadata(&next).unwrap().len(), std::fs::metadata(&path).unwrap().len());
        std::fs::rename(&next, &path).unwrap();
        assert_eq!(cache.questions_at(&path), 1, "the cache kept the old file's offset");
        assert_eq!(strict_questions(&path), Ok(1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn question_ids_follow_call_and_original_index_even_for_identical_titles() {
        let mut pending = PendingQuestions::default();
        pending.observe(question_call("request_user_input_async", "call-a", serde_json::json!([{"title":"Continue?"},{"title":"Continue?"}])).as_bytes());
        pending.observe(question_output("call-a", serde_json::json!({"accepted":true})).as_bytes());
        let original = pending.items();
        assert_ne!(original[0].id, original[1].id);
        pending.observe(question_answer("request_user_input_async", "call-a", &[0]).as_bytes());
        assert_eq!(pending.items(), [original[1].clone()]);
        pending.observe(question_call("request_user_input_async", "call-b", serde_json::json!([{"title":"Continue?"}])).as_bytes());
        pending.observe(question_output("call-b", serde_json::json!({"accepted":true})).as_bytes());
        let current = pending.items();
        assert_eq!(current[0], original[1]);
        assert_eq!(current[1].title, original[0].title);
        assert_ne!(current[1].id, original[0].id);
        assert_ne!(current[1].id, original[1].id);
    }

    #[test]
    fn async_questions_survive_acceptance_and_work_until_each_exact_answer() {
        let mut pending = PendingQuestions::default();
        pending.observe(question_call("request_user_input_async", "call-a", serde_json::json!([{"title":"Choose a format"},{"title":"Choose a language"}])).as_bytes());
        assert!(pending.items().is_empty());
        pending.observe(question_output("work", serde_json::json!({"output":"done"})).as_bytes());
        assert!(pending.items().is_empty());
        pending.observe(question_output("call-a", serde_json::json!({"accepted":true})).as_bytes());
        pending.observe(br#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"work","arguments":"{}"}}"#);
        pending.observe(question_output("work", serde_json::json!({"output":"done"})).as_bytes());
        assert_eq!(question_titles(&pending.items()), ["Choose a format", "Choose a language"]);
        pending.observe(question_answer("request_user_input_async", "other-call", &[0]).as_bytes());
        pending.observe(question_answer("request_user_input", "call-a", &[0]).as_bytes());
        assert_eq!(pending.items().len(), 2);
        pending.observe(question_answer("request_user_input_async", "call-a", &[1]).as_bytes());
        assert_eq!(question_titles(&pending.items()), ["Choose a format"]);
        pending.observe(question_answer("request_user_input_async", "call-a", &[0, 1]).as_bytes());
        assert!(pending.items().is_empty());
    }

    #[test]
    fn failed_async_requests_and_completed_sync_requests_do_not_stay_pending() {
        let mut pending = PendingQuestions::default();
        for output in [serde_json::json!({"accepted":false}),serde_json::json!({"error":"unavailable"})] {
            pending.observe(question_call("functions.request_user_input_async", "failure", serde_json::json!([{"title":"Pick one"}])).as_bytes());
            pending.observe(question_output("failure", output).as_bytes());
            assert!(pending.items().is_empty());
        }
        pending.observe(question_call("request_user_input", "sync", serde_json::json!([{"id":"format","question":"Which format?"}])).as_bytes());
        assert_eq!(question_titles(&pending.items()), ["Which format?"]);
        pending.observe(question_output("sync", serde_json::json!({"answers":{"format":{"answers":["PDF"]}}})).as_bytes());
        assert!(pending.items().is_empty());
    }

    #[test]
    fn question_projection_is_incremental_session_scoped_and_rebuilds_after_truncation() {
        let dir = std::env::temp_dir().join(format!("bca-pending-questions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.jsonl");
        let b = dir.join("b.jsonl");
        let call = question_call("request_user_input_async", "call-a", serde_json::json!([{"title":"Confirm export"}]));
        let mut bytes = format!("{call}\n{}\n", question_output("call-a", serde_json::json!({"accepted":true})));
        let answer = question_answer("request_user_input_async", "call-a", &[0]);
        let split = answer.len() / 2;
        bytes.push_str(&answer[..split]);
        std::fs::write(&a, &bytes).unwrap();
        std::fs::write(&b, format!("{}\n{}\n",
            question_call("request_user_input_async", "call-b", serde_json::json!([{"title":"Different session"}])),
            question_output("call-b", serde_json::json!({"accepted":true}))
        )).unwrap();
        let cache = SearchCache::default();
        cache.paths.lock().unwrap().extend([("a".into(),a.clone()),("b".into(),b.clone())]);
        let sessions = [Session { agent:"one",kind:"codex",session_id:"a" },Session { agent:"two",kind:"codex",session_id:"b" }];
        let pending = cache.pending_questions(&sessions[..1]);
        let original_id = pending["a"][0].id.clone();
        assert_eq!(pending.len(),1);
        assert_eq!(question_titles(&pending["a"]),["Confirm export"]);
        assert_eq!(cache.pending_questions(&sessions[..1]),pending);
        assert_eq!(question_titles(&cache.pending_questions(&sessions)["b"]),["Different session"]);
        bytes.push_str(&answer[split..]);
        bytes.push('\n');
        std::fs::write(&a,&bytes).unwrap();
        assert!(!cache.pending_questions(&sessions).contains_key("a"));
        assert!(cache.pending_questions(&sessions[..1]).is_empty());
        // A shorter replacement resets both the message index and pending questions.
        std::fs::write(&a,format!("{call}\n{}\n",question_output("call-a",serde_json::json!({"accepted":true})))).unwrap();
        assert_eq!(question_titles(&cache.pending_questions(&sessions[..1])["a"]),["Confirm export"]);
        let restarted = SearchCache::default();
        restarted.paths.lock().unwrap().insert("a".into(),a.clone());
        let rebuilt = restarted.pending_questions(&sessions[..1]);
        assert_eq!(question_titles(&rebuilt["a"]),["Confirm export"]);
        assert_eq!(rebuilt["a"][0].id, original_id);
        assert!(cache.pending_questions(&[Session { agent:"one",kind:"claude",session_id:"a" }]).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_each_clis_messages_and_skips_tools_and_context() {
        let claude_user = r#"{"type":"user","message":{"role":"user","content":"How do I split the screen"}}"#;
        let claude_reply = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"Use dockview"},{"type":"tool_use","name":"Bash"}]}}"#;
        let claude_tool = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"secret output"}]}}"#;
        let claude_meta = r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"meta"}}"#;
        let codex = r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#;
        let codex_ctx = r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}"#;
        let codebuddy = r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"Hunyuan"}]}"#;
        let kimi = r#"{"type":"context.append_message","message":{"role":"user","content":[{"type":"text","text":"Kimi update"}],"toolCalls":[]}}"#;
        let got = |l: &str| said(l).map(|m| (m.user, m.text));
        assert_eq!(got(claude_user), Some((true, "How do I split the screen".into())));
        assert_eq!(got(claude_reply), Some((false, "Use dockview".into())));
        assert_eq!(got(claude_tool), None);
        assert_eq!(got(claude_meta), None);
        assert_eq!(got(codex), Some((false, "done".into())));
        assert_eq!(got(codex_ctx), None);
        assert_eq!(got(codebuddy), Some((true, "Hunyuan".into())));
        assert_eq!(got(kimi), Some((true, "Kimi update".into())));
        assert_eq!(got("not json"), None);
    }

    #[test]
    fn file_labels_include_late_reply_links_and_exclude_web_images_and_duplicates() {
        let reply = format!("{} [Research results](</reports/a file.docx>) [Research results](/reports/again.docx) [Website](https://example.com/a) ![Image](/reports/a.png) [Email](mailto:a@example.com)", "é".repeat(400));
        let mut labels = Vec::new();
        file_link_labels(&reply, &mut labels);
        assert_eq!(labels, vec![
            CodexFileLink { label: "Research results".into(), target: "/reports/a file.docx".into() },
            CodexFileLink { label: "Research results".into(), target: "/reports/again.docx".into() },
        ]);
        file_link_labels("[Plain title](reports/a(1).md) [Another](plain.docx)", &mut labels);
        labels.retain(|link| local_file_target(&link.target));
        assert_eq!(labels[2..], [
            CodexFileLink { label: "Plain title".into(), target: "reports/a(1).md".into() },
            CodexFileLink { label: "Another".into(), target: "plain.docx".into() },
        ]);
    }

    #[test]
    fn session_file_labels_use_only_recent_assistant_replies_and_incremental_updates() {
        let dir = std::env::temp_dir().join(format!("bca-file-labels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.jsonl");
        let b = dir.join("b.jsonl");
        let message = |role: &str, text: &str| format!("{}\n", serde_json::json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":"output_text","text":text}]}}));
        let mut text = message("assistant", "[Too old](old.md)");
        for _ in 0..32 { text.push_str(&message("assistant", "done")); }
        text.push_str(&message("user", "[User input](user.md)"));
        text.push_str(&message("assistant", &format!("{} [This session result](reports/a.docx)", "é".repeat(400))));
        std::fs::write(&a, &text).unwrap();
        std::fs::write(&b, message("assistant", "[Other session](reports/b.docx)")).unwrap();
        let cache = SearchCache::default();
        cache.paths.lock().unwrap().extend([("a".into(), a.clone()), ("b".into(), b.clone())]);
        let session = Session { agent: "one", kind: "codex", session_id: "a" };
        assert_eq!(cache.codex_file_link_labels(&session), vec![CodexFileLink { label: "This session result".into(), target: "reports/a.docx".into() }]);
        text.push_str(&message("assistant", "[New result](reports/new.docx)"));
        std::fs::write(&a, &text).unwrap();
        assert_eq!(cache.codex_file_link_labels(&session), vec![CodexFileLink { label: "New result".into(), target: "reports/new.docx".into() }, CodexFileLink { label: "This session result".into(), target: "reports/a.docx".into() }]);
        text.push_str(&message("assistant", "[This session result](https://example.com/different)"));
        std::fs::write(&a, text).unwrap();
        assert_eq!(cache.codex_file_link_labels(&session), vec![CodexFileLink { label: "New result".into(), target: "reports/new.docx".into() }]);
        assert!(cache.codex_file_link_labels(&Session { kind: "claude", ..session }).is_empty());
        assert_eq!(cache.codex_file_link_labels(&Session { agent: "two", kind: "codex", session_id: "b" }), vec![CodexFileLink { label: "Other session".into(), target: "reports/b.docx".into() }]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_labels_reject_web_conflicts_after_the_bound_but_keep_every_file() {
        let mut labels = Vec::new();
        file_link_labels("[Same](file:///reports/a.docx) [Same](file:///reports/a.docx) [Conflict](/reports/b.docx)", &mut labels);
        for i in 0..126 { file_link_labels(&format!("[file{i}](a.md)"), &mut labels); }
        assert_eq!(labels.len(), 128);
        reject_conflicting_file_labels("[Conflict](https://example.com/b) [Same](/reports/other.docx)", &mut labels);
        labels.retain(|link| local_file_target(&link.target));
        assert!(!labels.iter().any(|link| link.label == "Conflict"));
        assert_eq!(labels.iter().filter(|link| link.label == "Same").count(), 1);
    }

    #[test]
    fn web_citations_leave_local_slots_available_and_conflicts_work_in_either_order() {
        let citations = (0..140).map(|i| format!("[ref{i}](https://example.com/{i}) [bookmark{i}](#section{i})")).collect::<Vec<_>>().join(" ");
        let document = "[Word](</reports/report.docx>)";
        for texts in [[citations.as_str(), document], [document, citations.as_str()]] {
            let mut labels = Vec::new();
            for text in texts { file_link_labels(text, &mut labels); }
            for text in texts { reject_conflicting_file_labels(text, &mut labels); }
            labels.retain(|link| local_file_target(&link.target));
            assert_eq!(labels, vec![CodexFileLink { label: "Word".into(), target: "/reports/report.docx".into() }]);
        }
        for conflict in ["[Word](https://example.com/report)", "[Word](#section)"] {
            for texts in [[conflict, document], [document, conflict]] {
                let mut labels = Vec::new();
                for text in texts { file_link_labels(text, &mut labels); }
                for text in texts { reject_conflicting_file_labels(text, &mut labels); }
                labels.retain(|link| local_file_target(&link.target));
                assert!(labels.is_empty());
            }
        }
        // The same title under two files (two résumés, each with "PDF") keeps both, in reply order.
        let mut labels = Vec::new();
        let both = "- App development [PDF review](</cv/agent.pdf>)\n- Data analysis [PDF review](</cv/data.pdf>)";
        file_link_labels(both, &mut labels);
        reject_conflicting_file_labels(both, &mut labels);
        assert_eq!(labels, vec![
            CodexFileLink { label: "PDF review".into(), target: "/cv/agent.pdf".into() },
            CodexFileLink { label: "PDF review".into(), target: "/cv/data.pdf".into() },
        ]);
    }

    #[test]
    fn file_labels_are_bounded_and_ignore_oversized_labels() {
        let mut labels = Vec::new();
        file_link_labels(&format!("[{}](a.md)", "é".repeat(257)), &mut labels);
        assert!(labels.is_empty());
        for i in 0..140 { file_link_labels(&format!("[file{i}](a.md)"), &mut labels); }
        assert_eq!(labels.len(), 128);
    }

    #[test]
    fn counts_matches_and_shows_the_newest_ignoring_ascii_case() {
        let msgs = vec![
            Msg { user: true, text: "first Bca note".into() },
            Msg { user: false, text: "nothing here".into() },
            Msg { user: false, text: "later the BCA sidebar".into() },
        ];
        assert_eq!(find(&msgs, "bca"), Some((2, "later the BCA sidebar".into(), false)));
        assert_eq!(find(&msgs, "absent"), None);
    }

    #[test]
    fn snippet_is_one_line_around_the_match() {
        let text = "a long—long—long intro\nthen—at last—split panes\nafter";
        let at = text.find("split").unwrap();
        let s = snippet(text, at, "split".len());
        assert!(s.starts_with('…') && s.contains("then—at last—split panes after") && !s.contains('\n'), "{s}");
    }

    #[test]
    fn reads_only_what_was_appended() {
        let dir = std::env::temp_dir().join(format!("bca-search-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("t.jsonl");
        std::fs::write(&f, "{\"type\":\"message\",\"role\":\"user\",\"content\":\"one\"}\n{\"type\":\"message\",\"role\"").unwrap();
        let mut idx = FileIdx::default();
        catch_up(&f, &mut idx);
        assert_eq!(idx.msgs.len(), 1);
        // The half-written line is finished later and read then, once.
        let mut all = std::fs::read_to_string(&f).unwrap();
        all.push_str(":\"assistant\",\"content\":\"two\"}\n");
        std::fs::write(&f, all).unwrap();
        catch_up(&f, &mut idx);
        catch_up(&f, &mut idx);
        assert_eq!(idx.msgs.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
