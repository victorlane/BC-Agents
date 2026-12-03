//! What the Changes tab of a conversation shows (`bca::changes`), read off the UI thread: its turns, one turn's
//! diff or its branch against the base, and who changed each hunk of the branch; and its pending review
//! (`bca::review`), sent through the inbox with an optional sign-off.

use bca::agent::Res;
use bca::changes::{self, Attribution, Changes, Target, Turn};
use bca::review::{LineComment, Verdict};
use std::path::Path;

/// Lines of context in the diff the tab draws: whole files (each at most `changes::LARGE_BYTES`), so every unchanged
/// region can be expanded.
const CONTEXT: u32 = 1_000_000;

/// Which diff the tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    /// A turn of the conversation; `None`: its latest.
    Turn(Option<u32>),
    Branch,
}

/// One diff, ready to draw.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub which: Which,
    /// The conversation's turns, oldest first.
    pub turns: Vec<Turn>,
    /// `None` when there is nothing to compare yet (no turn snapshot).
    pub target: Option<Target>,
    pub changes: Changes,
}

/// Reads conversation `name`'s turns and the diff `which` names. Blocking: runs git.
pub fn load(home: &Path, name: &str, which: Which) -> Res<Loaded> {
    let record = bca::agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
    let cwd = Path::new(&record.cwd);
    let root = changes::root_of(cwd)?;
    let turns = changes::turns(&root, Some(name))?;
    let target = match which {
        Which::Branch => Some(changes::branch_target(home, cwd)?),
        Which::Turn(_) if turns.is_empty() => None,
        Which::Turn(n) => Some(changes::turn_target(&root, name, n)?),
    };
    let changes = match &target {
        Some(t) => changes::compare(&t.root, &t.from, &t.to, CONTEXT)?,
        None => Changes::default(),
    };
    Ok(Loaded { which, turns, target, changes })
}

/// What a view of conversation `name`'s changes depends on (see `bca::changes::view_fingerprint`): when it is unchanged
/// the view keeps the diff it has. Blocking: a few quick git reads.
pub fn fingerprint(name: &str, which: Which) -> Res<String> {
    let record = bca::agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
    let live = which == Which::Branch || matches!(which, Which::Turn(None));
    changes::view_fingerprint(Path::new(&record.cwd), name, live)
}

/// Who last changed each hunk of a branch diff. Blocking: runs git once per turn snapshot read.
pub fn attribute(target: &Target) -> Res<Vec<Attribution>> {
    changes::attribute(target)
}

/// Sends the review to conversation `name`; with `sign`, records the task's sign-off first (the person confirms it
/// with Touch ID, their password or Windows Hello). Returns what was done.
pub fn send_review(home: &Path, name: &str, target: &Target, verdict: Verdict, comments: &[LineComment], sign: bool) -> Res<String> {
    let about = in_sentence(&target.title);
    let mut said = Vec::new();
    if sign && verdict == Verdict::Approve {
        // The branch view's commit is HEAD; a turn's is a snapshot no branch has.
        let head = target.live.then_some(target.commit.as_str());
        said.push(format!("Signed off: {}.", bca::sign::approve_task_of(home, name, &format!("Reviewed {about}"), head)?));
    }
    bca::review::send(home, name, verdict, &about, comments)?;
    said.insert(0, format!("Sent the review to {name}; it is typed in once the agent can take input."));
    Ok(said.join(" "))
}

/// A view's title inside a sentence: `Turn 7` becomes `turn 7`; branch names stay as they are.
fn in_sentence(title: &str) -> String {
    match title.split_once(' ') {
        Some((first @ ("Turn" | "Uncommitted"), rest)) => format!("{} {rest}", first.to_lowercase()),
        _ => title.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_read_inside_a_sentence() {
        assert_eq!(in_sentence("Turn 7"), "turn 7");
        assert_eq!(in_sentence("Uncommitted changes on main"), "uncommitted changes on main");
        assert_eq!(in_sentence("bca/x/claude against main"), "bca/x/claude against main");
    }
}
