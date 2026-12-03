//! What a conversation changed: a snapshot of its folder at the end of every turn, and its branch against its base.
//!
//! When a turn ends (the hook, as for checkpoints) `bca turn-snapshot <agent>` commits the working tree as it is,
//! with the checkpoint's temporary index (`checkpoint::working_tree`), and keeps the commit under
//! `refs/bca/turns/<agent>/<n>` in that repository, so `git gc` keeps it and every worktree sees it. The commit's
//! parent is the checkout's HEAD; its message records the turn, the agent, the time, the branch, the commit the turn
//! is compared with (the newest snapshot on that branch, any agent's, so agents sharing a folder take turns; for the
//! first, where the agent's own worktree branched off, else HEAD) and the turn's file and line counts. A turn that changed nothing records nothing, so turn numbers count the
//! turns that changed files. The newest [`KEEP`] snapshots of each agent are kept.
//!
//! The branch view compares the branch's merge-base with its base (an agent's own worktree), or HEAD (any other
//! folder), with the working tree, new files included. Its hunks are attributed to the newest turn snapshot on
//! that branch whose own diff added (or removed) the same lines: a best effort that ignores lines too short to
//! tell apart and edits made between turns.

use crate::agent::{self, Agent, Res};
use crate::checkpoint;
use crate::diff::{self, Kind};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Where turn snapshots are kept: `refs/bca/turns/<agent>/<n>`.
pub const PREFIX: &str = "refs/bca/turns/";
/// Snapshots kept per agent; older ones are deleted when a new one is taken.
pub const KEEP: usize = 200;
/// A file with more changed lines than this is summarized instead of shown.
pub const LARGE_LINES: u32 = 5000;
/// A file larger than this (either side) is summarized instead of shown.
pub const LARGE_BYTES: u64 = 1 << 20;
/// Turn snapshots read for attributing a branch's hunks.
pub const ATTRIBUTION_TURNS: usize = 100;

/// Files and lines a change touches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Stat {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

impl Stat {
    /// `4 files, +120 -18`.
    pub fn summary(&self) -> String {
        let files = if self.files == 1 { "1 file".to_string() } else { format!("{} files", self.files) };
        format!("{files}, +{} -{}", self.added, self.removed)
    }
}

/// One turn snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Turn {
    pub agent: String,
    pub n: u32,
    pub commit: String,
    /// What the turn is compared with: the previous snapshot, or for an agent's first where it started.
    pub base: String,
    /// Seconds since the Unix epoch.
    pub time: u64,
    pub branch: Option<String>,
    pub stat: Stat,
}

/// `git args` in `root` with `input` on its standard input; its whole output. Never asks on a terminal, runs no
/// hooks, and writes paths unquoted.
fn git_in(root: &Path, args: &[&str], input: Option<&[u8]>) -> Res<String> {
    let mut command = crate::sandbox::git_command(root)?;
    command
        .args(["--no-optional-locks", "-c", "core.hooksPath=/dev/null", "-c", "core.quotePath=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("Could not start git: {e}"))?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let input = input.to_vec();
        // Written beside the read, so a large answer cannot block the writer.
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let out = child.wait_with_output().map_err(|e| format!("git {}: {e}", args.first().unwrap_or(&"")))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git(root: &Path, args: &[&str]) -> Res<String> {
    git_in(root, args, None).map(|s| s.trim().to_string())
}

/// The options every diff here is read with, whatever the user's configuration says.
const DIFF: [&str; 7] = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--src-prefix=a/", "--dst-prefix=b/", "-M"];

fn diff_args<'a>(extra: &[&'a str], from: &'a str, to: &'a str) -> Vec<&'a str> {
    DIFF.iter().copied().chain(extra.iter().copied()).chain([from, to]).collect()
}

/// The text of `path` in commit (or tree) `rev` of the repository at `root`.
pub(crate) fn show(root: &Path, rev: &str, path: &str) -> Res<String> {
    git_in(root, &["show", &format!("{rev}:{path}")], None)
}

/// The top folder of the repository `cwd` is in.
pub fn root_of(cwd: &Path) -> Res<PathBuf> {
    git(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from).map_err(|_| format!("{} is not in a Git repository.", cwd.display()))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---- Turn snapshots ------------------------------------------------------------------------------------------------

/// `Key: value` lines of a snapshot's message.
fn trailer<'a>(message: &'a str, key: &str) -> Option<&'a str> {
    message.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(": ")).map(str::trim).filter(|v| !v.is_empty())
}

fn parse_turn(agent: &str, n: u32, commit: &str, message: &str) -> Turn {
    let mut stat = trailer(message, "Bca-Stat").unwrap_or_default().split_whitespace().map(|x| x.parse().unwrap_or(0));
    Turn {
        agent: agent.to_string(),
        n,
        commit: commit.to_string(),
        base: trailer(message, "Bca-Base").unwrap_or_default().to_string(),
        time: trailer(message, "Bca-Time").and_then(|t| t.parse().ok()).unwrap_or(0),
        branch: trailer(message, "Bca-Branch").map(str::to_string),
        stat: Stat { files: stat.next().unwrap_or(0), added: stat.next().unwrap_or(0), removed: stat.next().unwrap_or(0) },
    }
}

/// The turn snapshots in the repository at `root`, of `agent` or of every agent, by agent and then turn number.
pub fn turns(root: &Path, agent: Option<&str>) -> Res<Vec<Turn>> {
    let pattern = match agent {
        Some(a) => format!("{PREFIX}{a}/"),
        None => PREFIX.to_string(),
    };
    let listed = git_in(root, &["for-each-ref", "--format=%(refname)%1f%(objectname)%1f%(contents)%1e", &pattern], None)?;
    let mut out: Vec<Turn> = listed
        .split('\u{1e}')
        .filter_map(|record| {
            let mut parts = record.trim_start_matches('\n').splitn(3, '\u{1f}');
            let (name, commit, message) = (parts.next()?, parts.next()?, parts.next()?);
            let (who, n) = name.strip_prefix(PREFIX)?.rsplit_once('/')?;
            Some(parse_turn(who, n.parse().ok()?, commit, message))
        })
        .collect();
    out.sort_by(|a, b| a.agent.cmp(&b.agent).then(a.n.cmp(&b.n)));
    Ok(out)
}

/// `agent`'s latest turn snapshot in the repository `cwd` is in; `None` outside one or before its first.
pub fn last_turn(cwd: &Path, agent: &str) -> Option<Turn> {
    turns(&root_of(cwd).ok()?, Some(agent)).ok()?.pop()
}

/// Line counts between two commits or trees: (added, removed, path) per file, binary files counting 0.
fn numstat(root: &Path, from: &str, to: &str) -> Res<Vec<(u32, u32, bool, String)>> {
    let out = git_in(root, &diff_args(&["--numstat", "-z"], from, to), None)?;
    let mut fields = out.split('\0');
    let mut files = Vec::new();
    while let Some(head) = fields.next() {
        let mut cols = head.trim_start_matches('\n').splitn(3, '\t');
        let (Some(a), Some(r), Some(path)) = (cols.next(), cols.next(), cols.next()) else { continue };
        // A rename leaves the path empty and gives the old and new ones as the next two fields.
        let path = if path.is_empty() {
            fields.next();
            fields.next().unwrap_or_default().to_string()
        } else {
            path.to_string()
        };
        let binary = a == "-";
        files.push((a.parse().unwrap_or(0), r.parse().unwrap_or(0), binary, path));
    }
    Ok(files)
}

fn stat_of(numbers: &[(u32, u32, bool, String)]) -> Stat {
    numbers.iter().fold(Stat { files: numbers.len() as u32, ..Stat::default() }, |s, (a, r, _, _)| Stat { added: s.added + a, removed: s.removed + r, ..s })
}

/// Where an agent's first turn is compared from: where its own worktree branched off its base, else HEAD.
fn first_base(root: &Path, head: &str) -> String {
    crate::workspace::load_task(root)
        .ok()
        .flatten()
        .map(|t| t.base_branch)
        .filter(|b| !b.is_empty())
        .and_then(|base| git(root, &["merge-base", &base, head]).ok())
        .unwrap_or_else(|| head.to_string())
}

/// Takes a snapshot of `agent`'s folder at the end of a turn; `Ok(None)` when it is not in a Git repository with a
/// commit, or nothing changed since its last snapshot. `home` holds the temporary index.
pub fn record(home: &Path, agent: &Agent) -> Res<Option<Turn>> {
    let Ok(root) = root_of(Path::new(&agent.cwd)) else { return Ok(None) };
    let Ok(head) = git(&root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]) else { return Ok(None) };
    let tree = checkpoint::working_tree(home, &root)?;
    let branch = git(&root, &["symbolic-ref", "--short", "-q", "HEAD"]).ok().filter(|b| !b.is_empty());
    // Two turns ending together race for the same number; the loser takes the next.
    for _ in 0..5 {
        let all = turns(&root, None)?;
        // Compared with the newest snapshot on this branch, whoever took it: agents sharing a folder take turns.
        let base = all
            .iter()
            .filter(|t| t.branch == branch && !t.base.is_empty())
            .max_by_key(|t| (t.time, t.n))
            .map_or_else(|| first_base(&root, &head), |t| t.commit.clone());
        if git(&root, &["rev-parse", &format!("{base}^{{tree}}")])? == tree {
            return Ok(None);
        }
        let stat = stat_of(&numstat(&root, &base, &tree)?);
        let n = all.iter().filter(|t| t.agent == agent.name).map(|t| t.n).max().unwrap_or(0) + 1;
        let time = now();
        let mut message = format!(
            "BC Agents turn {n} of {name}\n\nBca-Turn: {n}\nBca-Agent: {name}\nBca-Time: {time}\nBca-Base: {base}\nBca-Stat: {} {} {}\n",
            stat.files,
            stat.added,
            stat.removed,
            name = agent.name
        );
        if let Some(b) = &branch {
            message.push_str(&format!("Bca-Branch: {b}\n"));
        }
        let commit = checkpoint::commit_tree(&root, &tree, Some(&head), &message)?;
        let reference = format!("{PREFIX}{}/{n}", agent.name);
        if git(&root, &["update-ref", &reference, &commit, ""]).is_ok() {
            prune(&root, &agent.name)?;
            return Ok(Some(Turn { agent: agent.name.clone(), n, commit, base, time, branch, stat }));
        }
    }
    Err("Other snapshots of this agent were being taken at the same time; this one was left out.".into())
}

/// Deletes all but `agent`'s newest [`KEEP`] snapshots.
fn prune(root: &Path, agent: &str) -> Res<()> {
    let list = turns(root, Some(agent))?;
    if list.len() <= KEEP {
        return Ok(());
    }
    let script: String = list[..list.len() - KEEP].iter().map(|t| format!("delete {PREFIX}{}/{}\n", t.agent, t.n)).collect();
    git_in(root, &["update-ref", "--stdin"], Some(script.as_bytes())).map(|_| ())
}

/// Takes the snapshot of a turn that just ended in a process of its own, so the hook returns at once.
pub fn spawn_record(agent: &str) {
    checkpoint::spawn_bca(&["turn-snapshot", agent]);
}

// ---- Comparing -------------------------------------------------------------------------------------------------------

/// One changed file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub path: String,
    /// The path before a rename or copy.
    pub old_path: Option<String>,
    /// Git's letter: `A`dded, `M`odified, `D`eleted, `R`enamed, `C`opied, `T`ype changed.
    pub status: char,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
    /// Too large to show ([`LARGE_LINES`], [`LARGE_BYTES`]): left out of the patch.
    pub large: bool,
}

/// What changed between two commits or trees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub files: Vec<FileChange>,
    /// The diff of every file that is not [`FileChange::large`], with `context` lines around each change.
    pub patch: String,
}

impl Changes {
    pub fn stat(&self) -> Stat {
        Stat {
            files: self.files.len() as u32,
            added: self.files.iter().map(|f| f.added).sum(),
            removed: self.files.iter().map(|f| f.removed).sum(),
        }
    }
}

/// A file of `git diff --raw`.
struct RawEntry {
    status: char,
    old: String,
    new: String,
    old_path: String,
    path: String,
}

/// `git diff --raw -z`, one entry per file.
fn raw(root: &Path, from: &str, to: &str) -> Res<Vec<RawEntry>> {
    let out = git_in(root, &diff_args(&["--raw", "-z", "--no-abbrev"], from, to), None)?;
    let mut fields = out.split('\0');
    let mut entries = Vec::new();
    while let Some(meta) = fields.next() {
        let Some(meta) = meta.trim_start_matches('\n').strip_prefix(':') else { continue };
        let cols: Vec<&str> = meta.split(' ').collect();
        let [_, _, old, new, status] = cols[..] else { continue };
        let letter = status.chars().next().unwrap_or('M');
        let first = fields.next().unwrap_or_default().to_string();
        let second = if matches!(letter, 'R' | 'C') { fields.next().unwrap_or_default().to_string() } else { first.clone() };
        entries.push(RawEntry { status: letter, old: old.to_string(), new: new.to_string(), old_path: first, path: second });
    }
    Ok(entries)
}

/// The size in bytes of each blob of `ids` that exists.
fn sizes(root: &Path, ids: &[&str]) -> Res<HashMap<String, u64>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let out = git_in(root, &["cat-file", "--batch-check=%(objectname) %(objectsize)"], Some(input.as_bytes()))?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let (id, size) = l.split_once(' ')?;
            Some((id.to_string(), size.parse().ok()?))
        })
        .collect())
}

/// What changed from `from` to `to` (commits or trees) in the repository at `root`, the patch with `context`
/// lines around each change.
pub fn compare(root: &Path, from: &str, to: &str, context: u32) -> Res<Changes> {
    let entries = raw(root, from, to)?;
    let counts: HashMap<String, (u32, u32, bool)> = numstat(root, from, to)?.into_iter().map(|(a, r, b, p)| (p, (a, r, b))).collect();
    let blobs: Vec<&str> = entries.iter().flat_map(|e| [e.old.as_str(), e.new.as_str()]).filter(|id| id.bytes().any(|b| b != b'0')).collect();
    let size = sizes(root, &blobs)?;
    let files: Vec<FileChange> = entries
        .iter()
        .map(|RawEntry { status, old, new, old_path, path }| {
            let (added, removed, binary) = counts.get(path).copied().unwrap_or((0, 0, false));
            let biggest = [old, new].iter().filter_map(|id| size.get(id.as_str())).copied().max().unwrap_or(0);
            FileChange {
                path: path.clone(),
                old_path: (old_path != path).then(|| old_path.clone()),
                status: *status,
                added,
                removed,
                binary,
                large: !binary && (added + removed > LARGE_LINES || biggest > LARGE_BYTES),
            }
        })
        .collect();
    let patch = if files.iter().all(|f| f.large) {
        String::new()
    } else {
        let unified = format!("--unified={context}");
        let mut args = diff_args(&[&unified], from, to);
        let excluded: Vec<String> = files
            .iter()
            .filter(|f| f.large)
            .flat_map(|f| std::iter::once(&f.path).chain(&f.old_path))
            .map(|p| format!(":(exclude,literal){p}"))
            .collect();
        args.push("--");
        args.push(".");
        args.extend(excluded.iter().map(String::as_str));
        git_in(root, &args, None)?
    };
    Ok(Changes { files, patch })
}

/// What a diff view compares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub root: PathBuf,
    pub from: String,
    /// A commit, or the tree of the working tree.
    pub to: String,
    pub title: String,
    /// The checkout's branch, for attribution.
    pub branch: Option<String>,
    /// The commit sign-offs and the CLI name: HEAD for the branch view, the snapshot for a turn.
    pub commit: String,
    /// The text is the working tree's (Open in Editor shows what the view shows).
    pub live: bool,
}

/// A cheap summary of everything a view of `agent`'s changes in `cwd` depends on: its turn snapshots, and for a live
/// view (`live`: the branch, or a conversation without turns) the checkout's HEAD, branches and working tree status.
/// Equal values mean the diff need not be read again.
pub fn view_fingerprint(cwd: &Path, agent: &str, live: bool) -> Res<String> {
    let root = root_of(cwd)?;
    let mut text: String = turns(&root, Some(agent))?.iter().map(|t| format!("{}:{}\n", t.n, t.commit)).collect();
    if live {
        for args in [
            &["rev-parse", "HEAD"][..],
            &["for-each-ref", "--format=%(objectname)", "refs/heads"][..],
            &["status", "--porcelain=v1", "--untracked-files=all"][..],
        ] {
            text.push_str(&git(cwd, args).unwrap_or_default());
            text.push('\n');
        }
        // Edits to files already listed as modified change no status line: their sizes and times do.
        for line in git(cwd, &["status", "--porcelain=v1", "--untracked-files=all"]).unwrap_or_default().lines() {
            if let Some(meta) = line.get(3..).and_then(|f| std::fs::metadata(cwd.join(f)).ok()) {
                let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
                text.push_str(&format!("{}:{modified}\n", meta.len()));
            }
        }
    }
    Ok(text)
}

/// Turn `n` of `agent` in `root` (`None`: its latest).
pub fn turn_target(root: &Path, agent: &str, n: Option<u32>) -> Res<Target> {
    let list = turns(root, Some(agent))?;
    let turn = match n {
        Some(n) => list.iter().find(|t| t.n == n).ok_or_else(|| format!("{agent} has no turn {n} (kept: the newest {KEEP})."))?,
        None => list.last().ok_or_else(|| format!("{agent} has no turn snapshots yet; one is taken when a turn that changed files ends."))?,
    };
    Ok(Target {
        root: root.to_path_buf(),
        from: turn.base.clone(),
        to: turn.commit.clone(),
        title: format!("Turn {}", turn.n),
        branch: turn.branch.clone(),
        commit: turn.commit.clone(),
        live: false,
    })
}

/// The branch of `cwd` against its base (an agent's own worktree: from where the two meet), or the working tree
/// against HEAD; uncommitted work and new files included. `home` holds the temporary index.
pub fn branch_target(home: &Path, cwd: &Path) -> Res<Target> {
    let root = root_of(cwd)?;
    let head = git(&root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).map_err(|_| "This repository has no commit yet.".to_string())?;
    let branch = git(&root, &["symbolic-ref", "--short", "-q", "HEAD"]).ok().filter(|b| !b.is_empty());
    let base = crate::workspace::load_task(&root).ok().flatten().map(|t| t.base_branch).filter(|b| !b.is_empty());
    let on = branch.clone().unwrap_or_else(|| "a detached HEAD".into());
    let (from, title) = match base.as_deref().and_then(|b| git(&root, &["merge-base", b, &head]).ok().map(|m| (b, m))) {
        Some((base, merge_base)) => (merge_base, format!("{on} against {base}")),
        None => (head.clone(), format!("Uncommitted changes on {on}")),
    };
    let to = checkpoint::working_tree(home, &root)?;
    Ok(Target { root, from, to, title, branch, commit: head, live: true })
}

/// Who last changed a hunk of a branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Attribution {
    pub path: String,
    /// The line the label goes under: the hunk's last new line, or its last old one when it only removes.
    pub line: u32,
    pub removed_only: bool,
    pub agent: String,
    pub turn: u32,
}

/// Enough of a line to tell it apart: two letters or digits.
fn telling(text: &str) -> bool {
    text.chars().filter(|c| c.is_alphanumeric()).nth(1).is_some()
}

/// The lines of `hunk` that identify it: its telling added lines, else its added lines, else its removed ones.
fn fingerprint(hunk: &diff::Hunk) -> (Kind, Vec<&str>) {
    let added: Vec<&str> = hunk.texts(Kind::Added).collect();
    if added.is_empty() {
        return (Kind::Removed, hunk.texts(Kind::Removed).collect());
    }
    let telling_lines: Vec<&str> = added.iter().copied().filter(|t| telling(t)).collect();
    (Kind::Added, if telling_lines.is_empty() { added } else { telling_lines })
}

/// For each hunk of `target`'s diff, the newest of the latest [`ATTRIBUTION_TURNS`] snapshots on its branch whose
/// own diff added (or, for a hunk that only removes, removed) one of its lines. Hunks no snapshot explains are left
/// out.
pub fn attribute(target: &Target) -> Res<Vec<Attribution>> {
    let root = &target.root;
    let patch = git_in(root, &diff_args(&["--unified=0"], &target.from, &target.to), None)?;
    let mut pending: Vec<(String, diff::Hunk)> =
        diff::parse(&patch).into_iter().flat_map(|f| f.hunks.iter().map(|h| (f.path().to_string(), h.clone())).collect::<Vec<_>>()).collect();
    let mut snapshots: Vec<Turn> = turns(root, None)?.into_iter().filter(|t| t.branch == target.branch && !t.base.is_empty()).collect();
    snapshots.sort_by(|a, b| b.time.cmp(&a.time).then(b.n.cmp(&a.n)));
    let mut found = Vec::new();
    for turn in snapshots.iter().take(ATTRIBUTION_TURNS) {
        if pending.is_empty() {
            break;
        }
        let paths: HashSet<&str> = pending.iter().map(|(p, _)| p.as_str()).collect();
        let spec: Vec<String> = paths.iter().map(|p| format!(":(literal){p}")).collect();
        let mut args = diff_args(&["--unified=0"], &turn.base, &turn.commit);
        args.push("--");
        args.extend(spec.iter().map(String::as_str));
        let Ok(patch) = git_in(root, &args, None) else { continue };
        let mut lines: HashMap<(String, Kind), HashSet<String>> = HashMap::new();
        for file in diff::parse(&patch) {
            for hunk in &file.hunks {
                for line in hunk.lines.iter().filter(|l| l.kind != Kind::Context) {
                    lines.entry((file.path().to_string(), line.kind)).or_default().insert(line.text.clone());
                }
            }
        }
        pending.retain(|(path, hunk)| {
            let (kind, texts) = fingerprint(hunk);
            let Some(seen) = lines.get(&(path.clone(), kind)) else { return true };
            if !texts.iter().any(|t| seen.contains(*t)) {
                return true;
            }
            let removed_only = hunk.new_len == 0;
            let line = if removed_only { hunk.old_start + hunk.old_len.saturating_sub(1) } else { hunk.new_start + hunk.new_len - 1 };
            found.push(Attribution { path: path.clone(), line, removed_only, agent: turn.agent.clone(), turn: turn.n });
            false
        });
    }
    Ok(found)
}

// ---- bca changes ---------------------------------------------------------------------------------------------------

pub const USAGE: &str = "bca changes — what a conversation changed, turn by turn, and its branch against its base

usage: bca changes <conversation> [--turn N|last | --branch] [--stat]
  (no option)    its turns: number, time, files and lines changed (a snapshot is taken when a turn ends)
  --turn N       the diff of turn N against the turn before it (last: the latest turn)
  --branch       the branch against its base from where they meet, uncommitted work and new files included;
                 outside an agent's own worktree, the working tree against HEAD
  --stat         the files with their line counts instead of the diff
<conversation> is a conversation name; --branch also takes a folder.";

/// `bca turn-snapshot NAME`: the hook's snapshot at the end of a turn.
pub fn run_snapshot(args: &[String]) -> Res<()> {
    let [name] = args else { return Err("usage: bca turn-snapshot NAME".into()) };
    let record_of = agent::load(name)?.ok_or_else(|| format!("No agent named {name}"))?;
    if let Some(turn) = record(&agent::bca_home(), &record_of)? {
        println!("{}", serde_json::to_string(&turn).map_err(|e| e.to_string())?);
    }
    Ok(())
}

pub fn run_cli(args: &[String]) -> Res<()> {
    let Some(who) = args.first().filter(|a| !matches!(a.as_str(), "help" | "-h" | "--help")) else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    let (mut turn, mut branch, mut stat) = (None, false, false);
    let mut words = rest.iter();
    while let Some(a) = words.next() {
        match a.as_str() {
            "--turn" => {
                let n = words.next().ok_or("--turn needs a number (or last)")?;
                turn = Some(if n == "last" { None } else { Some(n.parse::<u32>().map_err(|_| format!("{n:?} is not a turn number"))?) });
            }
            "--branch" => branch = true,
            "--stat" => stat = true,
            other => return Err(format!("bca changes does not take {other}. Run bca changes help for usage.")),
        }
    }
    if turn.is_some() && branch {
        return Err("Give --turn or --branch, not both.".into());
    }
    let (name, cwd) = crate::branch::folder_of(who)?;
    let root = root_of(&cwd)?;
    let target = match (turn, branch, &name) {
        (_, true, _) => branch_target(&agent::bca_home(), &cwd)?,
        (Some(n), false, Some(name)) => turn_target(&root, name, n)?,
        (None, false, Some(name)) => {
            let list = turns(&root, Some(name))?;
            if list.is_empty() {
                println!("No turn snapshots of {name} yet; one is taken when a turn that changed files ends.");
            }
            for t in list {
                println!("Turn {}\t{}\t{}", t.n, crate::sign::when(t.time), t.stat.summary());
            }
            return Ok(());
        }
        (_, false, None) => return Err("Turns need a conversation name; a folder only takes --branch.".into()),
    };
    let mode = if stat { "--stat=120" } else { "--unified=3" };
    let text = git_in(&target.root, &diff_args(&[mode], &target.from, &target.to), None)?;
    println!("{}", target.title);
    print!("{text}");
    if text.is_empty() {
        println!("No changes.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-changes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::platform::canonicalize(&dir).unwrap()
    }

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn agent(name: &str, cwd: &Path) -> Agent {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": "claude", "command": "claude", "cwd": cwd.display().to_string(),
            "created_at": 1, "status": "idle", "status_since": 1,
        }))
        .unwrap()
    }

    /// `<root>/proj` on `main` with one commit of `a.txt`.
    fn repo(root: &Path) -> PathBuf {
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        run(&proj, &["init", "-q", "-b", "main"]);
        for (k, v) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgsign", "false")] {
            run(&proj, &["config", k, v]);
        }
        std::fs::write(proj.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        run(&proj, &["add", "."]);
        run(&proj, &["commit", "-qm", "start"]);
        proj
    }

    #[test]
    fn each_turn_that_changed_files_gets_a_snapshot() {
        let root = temp("turns");
        let (proj, home) = (repo(&root), root.join("home"));
        let me = agent("claude-proj", &proj);
        assert_eq!(record(&home, &me).unwrap(), None, "nothing changed yet");

        std::fs::write(proj.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::write(proj.join("b.txt"), "new\n").unwrap();
        let status_before = run(&proj, &["status", "--porcelain"]);
        let first = record(&home, &me).unwrap().expect("a snapshot");
        assert_eq!(run(&proj, &["status", "--porcelain"]), status_before, "the checkout and its index are untouched");
        assert_eq!((first.n, first.branch.as_deref()), (1, Some("main")));
        assert_eq!(first.stat, Stat { files: 2, added: 2, removed: 1 });
        assert_eq!(first.stat.summary(), "2 files, +2 -1");
        assert_eq!(first.base, run(&proj, &["rev-parse", "HEAD"]), "the first turn is compared with HEAD");
        assert_eq!(record(&home, &me).unwrap(), None, "an unchanged turn records nothing");

        std::fs::remove_file(proj.join("b.txt")).unwrap();
        let second = record(&home, &me).unwrap().unwrap();
        assert_eq!((second.n, second.base.as_str()), (2, first.commit.as_str()));
        assert_eq!(second.stat, Stat { files: 1, added: 0, removed: 1 });
        assert_eq!(turns(&proj, Some("claude-proj")).unwrap(), vec![first.clone(), second.clone()]);
        assert_eq!(last_turn(&proj, "claude-proj"), Some(second.clone()));
        assert!(turns(&proj, Some("other")).unwrap().is_empty());

        let shown = compare(&proj, &second.base, &second.commit, 3).unwrap();
        assert_eq!(shown.files, [FileChange { path: "b.txt".into(), status: 'D', removed: 1, ..FileChange::default() }]);
        assert!(shown.patch.contains("-new"), "{}", shown.patch);
        let target = turn_target(&proj, "claude-proj", None).unwrap();
        assert_eq!((target.title.as_str(), target.to.as_str()), ("Turn 2", second.commit.as_str()));
        assert!(turn_target(&proj, "claude-proj", Some(9)).is_err());
    }

    #[test]
    fn only_the_newest_snapshots_are_kept() {
        let root = temp("prune");
        let (proj, home) = (repo(&root), root.join("home"));
        let me = agent("codex-proj", &proj);
        let commit = run(&proj, &["rev-parse", "HEAD"]);
        // KEEP + 2 snapshots, the last two through `record`.
        let script: String = (1..=KEEP).map(|n| format!("create {PREFIX}codex-proj/{n} {commit}\n")).collect();
        git_in(&proj, &["update-ref", "--stdin"], Some(script.as_bytes())).unwrap();
        for text in ["x\n", "y\n"] {
            std::fs::write(proj.join("a.txt"), text).unwrap();
            record(&home, &me).unwrap().unwrap();
        }
        let kept = turns(&proj, Some("codex-proj")).unwrap();
        assert_eq!(kept.len(), KEEP);
        assert_eq!((kept[0].n, kept.last().unwrap().n), (3, KEEP as u32 + 2));
    }

    #[test]
    fn large_and_binary_files_are_summarized() {
        let root = temp("large");
        let proj = repo(&root);
        let from = run(&proj, &["rev-parse", "HEAD"]);
        std::fs::write(proj.join("big.txt"), "x\n".repeat(LARGE_LINES as usize + 1)).unwrap();
        std::fs::write(proj.join("img.bin"), [0u8, 1, 2, 0, 255]).unwrap();
        std::fs::write(proj.join("a.txt"), "one\ntwo\n").unwrap();
        let to = checkpoint::working_tree(&root.join("home"), &proj).unwrap();
        let changes = compare(&proj, &from, &to, 3).unwrap();
        let summary: Vec<_> = changes.files.iter().map(|f| (f.path.as_str(), f.status, f.large, f.binary)).collect();
        assert_eq!(summary, [("a.txt", 'M', false, false), ("big.txt", 'A', true, false), ("img.bin", 'A', false, true)]);
        assert!(!changes.patch.contains("big.txt") && changes.patch.contains("a/a.txt"), "{}", changes.patch);
        assert_eq!(changes.stat(), Stat { files: 3, added: LARGE_LINES + 1, removed: 1 });
    }

    #[test]
    fn the_branch_view_compares_with_the_base_and_names_who_changed_each_hunk() {
        let root = temp("branch");
        let (proj, home) = (repo(&root), root.join("home"));
        // An agent's own worktree on its branch, with its task note naming the base.
        let wt = root.join("proj-wt/task-claude");
        let placed = crate::branch::place(&proj, Some("task"), "claude").unwrap().unwrap();
        assert_eq!(placed.root, wt);
        // The base moves on: not part of what the branch would merge.
        std::fs::write(proj.join("main.txt"), "main\n").unwrap();
        run(&proj, &["add", "."]);
        run(&proj, &["commit", "-qm", "main moves"]);

        let (claude, codex) = (agent("claude", &wt), agent("codex", &wt));
        std::fs::write(wt.join("a.txt"), "one\ntwo by claude\nthree\n").unwrap();
        let first = record(&home, &claude).unwrap().unwrap();
        assert_eq!(first.base, run(&wt, &["merge-base", "main", "HEAD"]), "an own worktree's first turn starts where it branched");
        std::fs::write(wt.join("c.txt"), "codex was here\n").unwrap();
        run(&wt, &["add", "c.txt"]);
        run(&wt, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "codex"]);
        record(&home, &codex).unwrap().unwrap();
        // Untracked, between turns: no snapshot knows it.
        std::fs::write(wt.join("d.txt"), "by hand\n").unwrap();

        let target = branch_target(&home, &wt).unwrap();
        assert_eq!(target.title, "bca/task/claude against main");
        let changes = compare(&wt, &target.from, &target.to, 3).unwrap();
        let paths: Vec<_> = changes.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "c.txt", "d.txt"], "the branch's work, new files included, not main's");
        let mut who = attribute(&target).unwrap();
        who.sort_by(|a, b| a.path.cmp(&b.path));
        let labels: Vec<_> = who.iter().map(|a| (a.path.as_str(), a.line, a.agent.as_str(), a.turn)).collect();
        assert_eq!(labels, [("a.txt", 2, "claude", 1), ("c.txt", 1, "codex", 1)]);

        // Outside an own worktree: the working tree against HEAD.
        std::fs::write(proj.join("a.txt"), "changed\n").unwrap();
        let plain = branch_target(&home, &proj).unwrap();
        assert_eq!(plain.title, "Uncommitted changes on main");
        assert_eq!(plain.from, run(&proj, &["rev-parse", "HEAD"]));
    }

    #[test]
    fn telling_lines_have_two_letters_or_digits() {
        assert!(telling("ab") && telling(" x1 "));
        assert!(!telling("}") && !telling("  ") && !telling("a);"));
    }
}
