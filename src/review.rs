//! Reviews of a conversation's changes: line comments with the lines they quote, and a verdict, sent to the agent as
//! one message through its inbox, which waits until the agent can take input (as `bca tell --queue` and pull request
//! feedback do). The app keeps a conversation's pending review in `<home>/reviews/<conversation>.json` until it is
//! sent; `bca review` sends one from a terminal (a lead agent's).

use crate::agent::{self, Res};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Lines quoted per comment; longer selections are cut with a note.
const QUOTE_LINES: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    #[default]
    Comment,
    RequestChanges,
    Approve,
}

impl Verdict {
    pub const ALL: [Verdict; 3] = [Verdict::Comment, Verdict::RequestChanges, Verdict::Approve];

    pub fn label(self) -> &'static str {
        match self {
            Verdict::Comment => "Comment",
            Verdict::RequestChanges => "Request changes",
            Verdict::Approve => "Approve",
        }
    }
}

/// A comment on lines of one file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineComment {
    pub id: u64,
    pub path: String,
    pub start: u32,
    pub end: u32,
    /// The lines are the old file's: they were removed.
    #[serde(default)]
    pub old_side: bool,
    /// The lines commented on, as the diff showed them.
    #[serde(default)]
    pub quoted: Vec<String>,
    pub text: String,
    /// The view it was written on (`Turn 7`, a branch title), where the app shows it beside its lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}

impl LineComment {
    /// `src/lib.rs:12-14`, with `(removed)` for old lines.
    pub fn place(&self) -> String {
        let lines = if self.end > self.start { format!("{}-{}", self.start, self.end) } else { self.start.to_string() };
        let removed = if self.old_side { " (removed)" } else { "" };
        format!("{}:{lines}{removed}", self.path)
    }
}

/// A review being written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub comments: Vec<LineComment>,
    #[serde(default)]
    pub verdict: Verdict,
}

impl Pending {
    /// Adds `comment` with a new id, or replaces the one with its id. Returns the id.
    pub fn put(&mut self, mut comment: LineComment) -> u64 {
        if let Some(old) = self.comments.iter_mut().find(|c| c.id == comment.id && comment.id != 0) {
            *old = comment.clone();
            return comment.id;
        }
        comment.id = self.comments.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let id = comment.id;
        self.comments.push(comment);
        id
    }

    pub fn remove(&mut self, id: u64) {
        self.comments.retain(|c| c.id != id);
    }
}

fn path(home: &Path, name: &str) -> PathBuf {
    home.join("reviews").join(format!("{name}.json"))
}

/// Conversation `name`'s pending review (empty when it has none or the file is unreadable).
pub fn load(home: &Path, name: &str) -> Pending {
    std::fs::read(path(home, name)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Keeps `pending` for conversation `name`; an empty one removes the file.
pub fn save(home: &Path, name: &str, pending: &Pending) -> Res<()> {
    agent::check_name(name)?;
    let file = path(home, name);
    if *pending == Pending::default() {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(file.parent().unwrap_or(home)).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&file, &serde_json::to_string_pretty(pending).map_err(|e| e.to_string())?)
}

/// The message the agent gets: the verdict on `about` (`turn 7`, `bca/x/claude against main`), then each comment
/// with its place and the lines it quotes.
pub fn message(verdict: Verdict, about: &str, comments: &[LineComment]) -> Res<String> {
    if comments.is_empty() && verdict != Verdict::Approve {
        return Err("Add a comment first, or approve.".into());
    }
    let said = match verdict {
        Verdict::Comment => "comments",
        Verdict::RequestChanges => "changes requested",
        Verdict::Approve => "approved",
    };
    let mut text = format!("Review of your changes ({about}): {said}.");
    for (i, c) in comments.iter().enumerate() {
        text.push_str(&format!("\n\n{}. {}", i + 1, c.place()));
        for line in c.quoted.iter().take(QUOTE_LINES) {
            text.push_str(&format!("\n   > {line}"));
        }
        if c.quoted.len() > QUOTE_LINES {
            text.push_str(&format!("\n   > … ({} more lines)", c.quoted.len() - QUOTE_LINES));
        }
        for line in c.text.trim().lines() {
            text.push_str(&format!("\n   {line}"));
        }
    }
    text.push_str(match (verdict, comments.is_empty()) {
        (Verdict::Approve, true) => "\n\nNo changes needed.",
        (Verdict::Approve, false) => "\n\nThe comments are optional suggestions.",
        (Verdict::RequestChanges, _) => "\n\nAddress each comment, then say what you changed.",
        (Verdict::Comment, _) => "\n\nAnswer the comments; change code only where they ask for it.",
    });
    Ok(text)
}

/// Queues the review to conversation `name`; it is typed in once the agent can take input.
pub fn send(home: &Path, name: &str, verdict: Verdict, about: &str, comments: &[LineComment]) -> Res<()> {
    let text = message(verdict, about, comments)?;
    let record = agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
    if !matches!(record.kind, agent::Kind::Claude | agent::Kind::Codex) {
        return Err("Only Claude and Codex conversations take queued messages; copy the review into the conversation instead.".into());
    }
    let id = format!("review-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    crate::inbox::enqueue(home, &record, &id, &text, None, None).map(|_| ())
}

/// Lines `start..=end` of `path` in the repository at `root`: in commit `rev`, else in the working tree.
pub fn quote(root: &Path, rev: Option<&str>, path: &str, start: u32, end: u32) -> Vec<String> {
    let text = match rev {
        Some(rev) => crate::changes::show(root, rev, path).ok(),
        None => std::fs::read(root.join(path)).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
    };
    let Some(text) = text else { return Vec::new() };
    let skip = start.saturating_sub(1) as usize;
    text.lines().skip(skip).take((end.max(start) - start) as usize + 1).map(str::to_string).collect()
}

/// `file:line: text` or `file:start-end: text`.
pub fn parse_comment(arg: &str) -> Res<LineComment> {
    let bad = || format!("{arg:?} is not file:line: text (or file:start-end: text)");
    let (place, text) = arg.split_once(": ").ok_or_else(bad)?;
    let (path, lines) = place.rsplit_once(':').ok_or_else(bad)?;
    let (start, end) = match lines.split_once('-') {
        Some((a, b)) => (a.trim().parse::<u32>().map_err(|_| bad())?, b.trim().parse::<u32>().map_err(|_| bad())?),
        None => {
            let n = lines.trim().parse::<u32>().map_err(|_| bad())?;
            (n, n)
        }
    };
    if path.is_empty() || start == 0 || end < start || text.trim().is_empty() {
        return Err(bad());
    }
    Ok(LineComment { path: path.to_string(), start, end, text: text.trim().to_string(), ..LineComment::default() })
}

pub const USAGE: &str = "bca review — send a review of a conversation's changes to it

usage: bca review <conversation> [--comment 'file:line: text']... [--approve | --request-changes] [--sign] [--turn N]
  --comment 'file:line: text'   a comment on a line (file:start-end for several), path relative to the repository;
                                the lines are quoted as the file is now (with --turn N: as that turn left them)
  --approve                     approve (comments are then optional)
  --request-changes             ask for changes (default without either: comments only)
  --sign                        with --approve: record a sign-off for the conversation's task (bca sign): by this
                                conversation when it is one of the task's, else as the master, confirmed with
                                Touch ID or your password (macOS) or Windows Hello
  --turn N                      the review is about turn N (bca changes) rather than the branch
The review is queued: it is typed in once the agent can take input.";

pub fn run_cli(args: &[String]) -> Res<()> {
    let Some(name) = args.first().filter(|a| !matches!(a.as_str(), "help" | "-h" | "--help")) else {
        println!("{USAGE}");
        return Ok(());
    };
    let (mut comments, mut verdict, mut sign, mut turn) = (Vec::new(), Verdict::Comment, false, None);
    let mut words = args[1..].iter();
    while let Some(a) = words.next() {
        match a.as_str() {
            "--comment" => comments.push(parse_comment(words.next().ok_or("--comment needs 'file:line: text'")?)?),
            "--approve" => verdict = Verdict::Approve,
            "--request-changes" => verdict = Verdict::RequestChanges,
            "--sign" => sign = true,
            "--turn" => turn = Some(words.next().and_then(|n| n.parse::<u32>().ok()).ok_or("--turn needs a turn number")?),
            other => return Err(format!("bca review does not take {other}. Run bca review help for usage.")),
        }
    }
    if sign && verdict != Verdict::Approve {
        return Err("--sign records an approval; add --approve.".into());
    }
    let record = agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
    let root = crate::changes::root_of(Path::new(&record.cwd))?;
    let (about, rev) = match turn {
        Some(n) => {
            let target = crate::changes::turn_target(&root, name, Some(n))?;
            (format!("turn {n}"), Some(target.commit))
        }
        None => {
            let info = crate::branch::info(&root);
            let about = match &info {
                Some(i) if i.own => format!("{} against {}", i.branch, i.base.clone().unwrap_or_default()),
                Some(i) => format!("uncommitted changes on {}", i.branch),
                None => "the working tree".into(),
            };
            (about, None)
        }
    };
    for c in &mut comments {
        c.quoted = quote(&root, rev.as_deref(), &c.path, c.start, c.end);
    }
    let home = agent::bca_home();
    if sign {
        let head = crate::workspace::value(&root, &["rev-parse", "HEAD"]).ok();
        let signed = crate::sign::approve_task_of(&home, name, &format!("Reviewed {about}"), head.as_deref())?;
        println!("Signed off: {signed}");
    }
    send(&home, name, verdict, &about, &comments)?;
    println!("Queued the review to {name} ({}, {} comments).", verdict.label(), comments.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(path: &str, start: u32, end: u32, quoted: &[&str], text: &str) -> LineComment {
        LineComment { path: path.into(), start, end, quoted: quoted.iter().map(|q| q.to_string()).collect(), text: text.into(), ..LineComment::default() }
    }

    #[test]
    fn the_message_quotes_each_place_and_ends_with_what_to_do() {
        let comments = [
            comment("src/lib.rs", 12, 13, &["let a = 1;", "let b = 2;"], "Use a constant.\nAnd name it."),
            LineComment { old_side: true, ..comment("README.md", 3, 3, &["old"], "Why remove this?") },
        ];
        let text = message(Verdict::RequestChanges, "turn 7", &comments).unwrap();
        assert_eq!(
            text,
            "Review of your changes (turn 7): changes requested.\n\n\
             1. src/lib.rs:12-13\n   > let a = 1;\n   > let b = 2;\n   Use a constant.\n   And name it.\n\n\
             2. README.md:3 (removed)\n   > old\n   Why remove this?\n\n\
             Address each comment, then say what you changed."
        );
        assert_eq!(message(Verdict::Approve, "x", &[]).unwrap(), "Review of your changes (x): approved.\n\nNo changes needed.");
        assert!(message(Verdict::Comment, "x", &[]).is_err(), "a comment review needs a comment");
        let long = comment("a", 1, 20, &["l"; 20], "t");
        assert!(message(Verdict::Comment, "x", &[long]).unwrap().contains("> … (8 more lines)"));
    }

    #[test]
    fn comments_parse_from_the_command_line() {
        assert_eq!(parse_comment("src/a.rs:4: Rename this").unwrap(), comment("src/a.rs", 4, 4, &[], "Rename this"));
        assert_eq!(parse_comment("C:/x/a b.rs:4-9:  spaced ").unwrap(), comment("C:/x/a b.rs", 4, 9, &[], "spaced"));
        for bad in ["a.rs: no line", "a.rs:0: zero", "a.rs:5-2: backwards", "a.rs:3:", ":3: no file"] {
            assert!(parse_comment(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pending_review_survives_a_restart_and_goes_when_empty() {
        let home = std::env::temp_dir().join(format!("bca-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut pending = load(&home, "claude-x");
        assert_eq!(pending, Pending::default());
        let first = pending.put(comment("a", 1, 1, &[], "one"));
        let second = pending.put(comment("b", 2, 2, &[], "two"));
        assert_eq!((first, second), (1, 2));
        pending.put(LineComment { id: first, ..comment("a", 1, 1, &[], "edited") });
        pending.verdict = Verdict::Approve;
        save(&home, "claude-x", &pending).unwrap();
        let back = load(&home, "claude-x");
        assert_eq!(back.comments.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["edited", "two"]);
        assert_eq!(back.verdict, Verdict::Approve);
        save(&home, "claude-x", &Pending::default()).unwrap();
        assert!(!path(&home, "claude-x").exists());
        assert!(save(&home, "../evil", &back).is_err());
    }

    #[test]
    fn quotes_come_from_the_working_tree_or_a_commit() {
        let root = std::env::temp_dir().join(format!("bca-review-quote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("f.txt"), "a\nb\nc\n").unwrap();
        assert_eq!(quote(&root, None, "f.txt", 2, 3), ["b", "c"]);
        assert_eq!(quote(&root, None, "f.txt", 3, 9), ["c"]);
        assert!(quote(&root, None, "missing", 1, 1).is_empty());
    }
}
