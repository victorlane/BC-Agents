//! What Claude Code's `/goal` evaluator decided, read from the end of a conversation's transcript (JSONL).
//!
//! The one rule verified against a real run (Claude Code 2.1.335): the transcript gets a top-level line
//! `{"type":"attachment","attachment":{"type":"goal_status",…}}` each time the goal is set (`"sentinel":true`,
//! `"met":false`) and each time the evaluator judged a turn (`"met":true` with a `"reason"` when it was met).
//! Not yet seen in a real run, so matched loosely: the impossible verdict (assumed to be a `goal_status` with
//! `"met":false`, no sentinel, and a field saying impossible / failed / cleared), and the paused / unrecoverable-error
//! notices, looked for as system lines that mention them. Verify these with one real failing run (docs/GOALS.md).

use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// How much of a transcript's end is read.
pub const TAIL: u64 = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The evaluator found the condition met.
    Achieved(String),
    /// Impossible, or cleared after an unrecoverable error.
    Failed(String),
    /// A usage or rate limit paused the goal; it goes on by itself.
    Paused(String),
}

/// The last `TAIL` bytes of `path` (from the first full line), or empty when it cannot be read.
pub fn read_tail(path: &Path) -> String {
    let Ok(mut file) = std::fs::File::open(path) else { return String::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(TAIL);
    if file.seek(SeekFrom::Start(from)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if from == 0 { text } else { text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default() }
}

/// The latest verdict about the goal whose condition is `condition`, or `None` when the newest word on it is that it
/// is set, still active or judged not met yet. Lines about another condition (an earlier goal) are passed over.
pub fn verdict(tail: &str, condition: &str) -> Option<Verdict> {
    for line in tail.lines().rev() {
        let Ok(entry) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if let Some(status) = goal_status(&entry) {
            let about = status["condition"].as_str().map(str::trim);
            if about.is_some_and(|c| !same_condition(c, condition)) {
                continue;
            }
            return from_status(status);
        }
        if let Some(found) = from_notice(&entry, condition) {
            return found;
        }
    }
    None
}

fn same_condition(seen: &str, ours: &str) -> bool {
    let ours = ours.trim();
    seen == ours || (!seen.is_empty() && (ours.starts_with(seen) || seen.starts_with(ours)))
}

fn goal_status(entry: &Value) -> Option<&Value> {
    let attachment = &entry["attachment"];
    (attachment["type"].as_str() == Some("goal_status")).then_some(attachment)
}

fn reason_of(status: &Value) -> String {
    ["reason", "message", "error"].iter().find_map(|k| status[*k].as_str()).unwrap_or_default().trim().to_string()
}

fn from_status(status: &Value) -> Option<Verdict> {
    if status["met"].as_bool() == Some(true) {
        return Some(Verdict::Achieved(reason_of(status)));
    }
    if status["sentinel"].as_bool() == Some(true) {
        return None;
    }
    let says = |word: &str| {
        status[word].as_bool() == Some(true)
            || ["status", "result", "outcome", "state"].iter().any(|k| status[*k].as_str().is_some_and(|v| v.to_lowercase().contains(word)))
    };
    if ["impossible", "failed", "cleared", "error"].into_iter().any(says) {
        let reason = reason_of(status);
        return Some(Verdict::Failed(if reason.is_empty() { "The goal evaluator judged the condition impossible.".into() } else { reason }));
    }
    None
}

/// Claude Code's own notices about the goal, as system lines: `Some(None)` for one that settles nothing new (still
/// active), `Some(Some(_))` for a verdict, `None` for a line that is not such a notice.
fn from_notice(entry: &Value, condition: &str) -> Option<Option<Verdict>> {
    let system = entry["type"].as_str() == Some("system") || entry["isMeta"].as_bool() == Some(true);
    if !system || entry["subtype"].as_str() == Some("local_command") || entry["subtype"].as_str() == Some("stop_hook_summary") {
        return None;
    }
    let raw = entry["content"].as_str().or_else(|| entry["message"]["content"].as_str())?;
    let text = raw.replace(condition.trim(), " ").to_lowercase();
    if !text.contains("goal") {
        return None;
    }
    let reason = raw.trim().to_string();
    if text.contains("unrecoverable") || text.contains("goal failed") || text.contains("impossible") {
        return Some(Some(Verdict::Failed(reason)));
    }
    if text.contains("goal paused") {
        return Some(Some(Verdict::Paused(reason)));
    }
    if text.contains("goal achieved") || text.contains("goal met") {
        return Some(Some(Verdict::Achieved(reason)));
    }
    if text.contains("still active") {
        return Some(None);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const COND: &str = "cargo test passes and README lists the flag";

    fn set() -> String {
        format!(r#"{{"type":"attachment","attachment":{{"type":"goal_status","met":false,"sentinel":true,"condition":"{COND}"}},"uuid":"1"}}"#)
    }
    fn local_command() -> String {
        format!(r#"{{"type":"system","subtype":"local_command","content":"<local-command-stdout>Goal set: {COND}</local-command-stdout>","commandRun":{{"command":"goal","args":"{COND}"}}}}"#)
    }
    fn hook_summary() -> String {
        format!(r#"{{"type":"system","subtype":"stop_hook_summary","hookInfos":[{{"promptText":"{COND}"}}]}}"#)
    }
    fn met() -> String {
        format!(r#"{{"type":"attachment","attachment":{{"type":"goal_status","met":true,"condition":"{COND}","reason":"Tests pass, README updated","iterations":1,"durationMs":6718}}}}"#)
    }
    fn assistant(text: &str) -> String {
        format!(r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"{text}"}}]}}}}"#)
    }

    #[test]
    fn a_met_goal_status_is_achieved() {
        let tail = [set(), local_command(), assistant("Working on it"), hook_summary(), met()].join("\n");
        assert_eq!(verdict(&tail, COND), Some(Verdict::Achieved("Tests pass, README updated".into())));
    }

    #[test]
    fn a_goal_just_set_or_judged_not_met_has_no_verdict() {
        assert_eq!(verdict(&[set(), local_command()].join("\n"), COND), None);
        let not_met = format!(r#"{{"type":"attachment","attachment":{{"type":"goal_status","met":false,"condition":"{COND}","reason":"tests still fail"}}}}"#);
        assert_eq!(verdict(&[set(), not_met].join("\n"), COND), None);
    }

    #[test]
    fn the_agent_claiming_success_is_not_a_verdict() {
        assert_eq!(verdict(&[set(), assistant("goal achieved, goal met!")].join("\n"), COND), None);
    }

    #[test]
    fn an_earlier_goal_does_not_count() {
        let other = met().replace(COND, "an earlier condition");
        assert_eq!(verdict(&[other, set()].join("\n"), COND), None);
        assert_eq!(verdict(&[set(), met(), set()].join("\n"), COND), None, "set again after it was met: wait for the new verdict");
    }

    #[test]
    fn impossible_and_unrecoverable_are_failures() {
        let impossible = format!(r#"{{"type":"attachment","attachment":{{"type":"goal_status","met":false,"impossible":true,"condition":"{COND}","reason":"The API does not exist"}}}}"#);
        assert_eq!(verdict(&[set(), impossible].join("\n"), COND), Some(Verdict::Failed("The API does not exist".into())));
        let status = format!(r#"{{"type":"attachment","attachment":{{"type":"goal_status","met":false,"status":"failed","condition":"{COND}"}}}}"#);
        assert!(matches!(verdict(&status, COND), Some(Verdict::Failed(_))));
        let cleared = r#"{"type":"system","content":"Goal cleared after an unrecoverable error: 500"}"#;
        assert!(matches!(verdict(&[set(), cleared.to_string()].join("\n"), COND), Some(Verdict::Failed(r)) if r.contains("500")));
    }

    #[test]
    fn paused_and_still_active_notices() {
        let paused = r#"{"type":"system","content":"Goal paused: usage limit reached"}"#;
        assert!(matches!(verdict(&[set(), paused.to_string()].join("\n"), COND), Some(Verdict::Paused(_))));
        let active = r#"{"type":"system","content":"Goal still active, retrying"}"#;
        assert_eq!(verdict(&[met(), active.to_string()].join("\n"), COND), None);
    }

    #[test]
    fn the_tail_starts_at_a_full_line() {
        let dir = std::env::temp_dir().join(format!("bca-goal-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        let filler = "x".repeat(TAIL as usize);
        std::fs::write(&file, format!("{filler}\n{}\n", met())).unwrap();
        let tail = read_tail(&file);
        assert!(!tail.contains("xxx"));
        assert!(matches!(verdict(&tail, COND), Some(Verdict::Achieved(_))));
        assert_eq!(read_tail(&dir.join("missing")), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
