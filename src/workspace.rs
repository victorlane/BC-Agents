//! Git owns versions and worktrees. BC Agents adds a bounded task note, references, and a read-only retirement plan.

use crate::platform::Canonical;
use crate::agent::Res;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const NOTE: &str = "bca-task.json";
const NOTE_LIMIT: usize = 16 * 1024;

const GUIDE: &str = "bca workspace — shared Git history, separate file changes, handoff notes read on demand

  list [--json]                         List every worktree of this repository and its registered goal; unregistered ones are marked
  init --goal <goal> --scope <relative path> [--scope ...] [--json]
                                        Register a task in the current workspace; no new workspace, never overwrites a record
  create <name> <folder> --goal <goal> --scope <relative path> [--scope ...] [--base <commit>] [--json]
                                        Create branch bca/<name> from a committed version; caches and uncommitted files are not copied
  brief [--path <workspace>] [--json]   Goal, scope, next step, version, changed paths; no conversation or file contents copied
  handoff --done <done> --next <next step> [--blocker <blocker>] [--artifact <relative path> ...] [--json]
                                        Update the small handoff note of the current workspace; Git still keeps the code versions
  plan [--base <target branch>] [--json]
                                        List workspaces to keep or to review by hand; deletes nothing
  merge [--base main] [--check <command> ...] [--branch <branch> ...] [--json]
                                        The merge step: merge branches marked ready one by one into the integration workspace, run the checks,
                                        gather the entries in changelog.d/, then fast-forward main; conflicts and failed checks are skipped and listed

Parallel rule: every change starts with create in its own workspace; only merge moves main forward. create warns when its scope overlaps a workspace still in progress.
CHANGELOG entries go in changelog.d/<branch name, / replaced by ->.md on your own branch; merge gathers them under today, in the style of the CHANGELOG's existing date headings.
Register private working rules with git config bca.rules <file>; create puts uncommitted AGENTS.md/CLAUDE.md files in the new workspace pointing to it.
When done, committed and self-checked, mark it with handoff --ready; a commit after marking counts as not ready and needs a new mark.

When taking over, first use brief to confirm the folder, branch, goal and scope, then read AGENTS.md/HANDOFF.md, the current card, and the files you need.
Before changing anything, look at git status and git diff; after committing, the owner reviews and merges. Only one owner updates a workspace's task note at a time.
To hand off across agents, pass the workspace path and the brief entry; if the receiver has no access, it reports the missing path plainly and does not widen its own read access.
Keep source workspaces outside build folders; dependency downloads reuse Cargo's cache, and build output stays apart from candidates for delivery.
review in plan only means the version and file checks passed; still confirm no process is running and the task note is saved.";

#[derive(Default)]
struct Args {
    action: String,
    positional: Vec<String>,
    path: Option<PathBuf>,
    base: Option<String>,
    goal: Option<String>,
    scope: Vec<String>,
    done: Option<String>,
    next: Option<String>,
    blocker: Option<String>,
    artifacts: Vec<String>,
    ready: bool,
    checks: Vec<String>,
    branches: Vec<String>,
    json: bool,
}

fn parse(args: &[String]) -> Res<Args> {
    let mut parsed = Args {
        action: args.first().cloned().unwrap_or_else(|| "help".into()),
        ..Args::default()
    };
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--json" => parsed.json = true,
            "--path" if parsed.action == "brief" => parsed.path = Some(PathBuf::from(value()?)),
            "--ready" if parsed.action == "handoff" => parsed.ready = true,
            "--check" if parsed.action == "merge" => parsed.checks.push(value()?),
            "--branch" if parsed.action == "merge" => parsed.branches.push(value()?),
            "--base" if matches!(parsed.action.as_str(), "create" | "plan" | "merge") => {
                parsed.base = Some(value()?)
            }
            "--goal" if matches!(parsed.action.as_str(), "create" | "init") => {
                parsed.goal = Some(value()?)
            }
            "--scope" if matches!(parsed.action.as_str(), "create" | "init") => {
                parsed.scope.push(relative(&value()?)?)
            }
            "--done" if parsed.action == "handoff" => parsed.done = Some(value()?),
            "--next" if parsed.action == "handoff" => parsed.next = Some(value()?),
            "--blocker" if parsed.action == "handoff" => parsed.blocker = Some(value()?),
            "--artifact" if parsed.action == "handoff" => {
                parsed.artifacts.push(relative(&value()?)?)
            }
            _ if arg.starts_with('-') => {
                return Err(format!("{0} does not take {arg}", parsed.action));
            }
            _ => parsed.positional.push(arg.clone()),
        }
    }
    let expected = if parsed.action == "create" { 2 } else { 0 };
    if parsed.positional.len() != expected {
        return Err("Run bca workspace help to see the arguments.".into());
    }
    Ok(parsed)
}

fn relative(raw: &str) -> Res<String> {
    if raw.is_empty()
        || Path::new(raw)
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("Needs a relative path inside the workspace: {raw:?}"));
    }
    Ok(raw.to_owned())
}

// Worktree creation may run checkout filters; a deadline stops this command without replaying a partial add.
fn git_output(cwd: &Path, args: &[&str]) -> Res<Output> {
    let mut child = crate::sandbox::git_command(cwd)?
        .args(["--no-optional-locks", "-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start git: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("git stdout is not connected")?;
    let mut stderr = child.stderr.take().ok_or("git stderr is not connected")?;
    let out = thread::spawn(move || {
        let mut b = Vec::new();
        stdout.read_to_end(&mut b).map(|_| b)
    });
    let err = thread::spawn(move || {
        let mut b = Vec::new();
        stderr.read_to_end(&mut b).map(|_| b)
    });
    let deadline = Instant::now()
        + Duration::from_secs(if args.starts_with(&["worktree", "add"]) {
            60
        } else {
            15
        });
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(e) => format!("Waiting for git failed: {e}"),
                    _ => "git timed out; a create may be partly written to disk. Check with git worktree list first; BC Agents does not retry by itself."
                    .into(),
                });
            }
        }
    };
    let stdout = out
        .join()
        .map_err(|_| "Reading git stdout was cut off")?
        .map_err(|e| e.to_string())?;
    let stderr = err
        .join()
        .map_err(|_| "Reading git stderr was cut off")?
        .map_err(|e| e.to_string())?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn git(cwd: &Path, args: &[&str]) -> Res<String> {
    let out = git_output(cwd, args)?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("Git output is not UTF-8: {e}"))
}

/// `git <args>` in `cwd`, trimmed. Also `hindsight::project_root`'s.
pub(crate) fn value(cwd: &Path, args: &[&str]) -> Res<String> {
    Ok(git(cwd, args)?.trim().to_owned())
}

#[derive(Default, Serialize)]
struct Worktree {
    path: String,
    head: String,
    branch: String,
    locked: bool,
    prunable: bool,
    /// The registered goal; `None` when nobody recorded what this workspace is for.
    goal: Option<String>,
    /// Why the task note could not be read, when it exists but is unusable.
    note_error: Option<String>,
}

fn worktrees(cwd: &Path) -> Res<Vec<Worktree>> {
    let text = git(cwd, &["worktree", "list", "--porcelain", "-z"])?;
    let mut result = Vec::new();
    let mut row = Worktree::default();
    for field in text.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            if !row.path.is_empty() {
                result.push(row);
            }
            row = Worktree {
                path: path.into(),
                ..Worktree::default()
            };
        } else if let Some(head) = field.strip_prefix("HEAD ") {
            row.head = head.into();
        } else if let Some(branch) = field.strip_prefix("branch ") {
            row.branch = branch.trim_start_matches("refs/heads/").into();
        } else if field == "locked" || field.starts_with("locked ") {
            row.locked = true;
        } else if field == "prunable" || field.starts_with("prunable ") {
            row.prunable = true;
        }
    }
    if !row.path.is_empty() {
        result.push(row);
    }
    if result.is_empty() {
        return Err("No usable Git workspace in the current folder.".into());
    }
    Ok(result)
}

/// The repository's main checkout (Git lists it first), seen from any of its worktrees.
pub(crate) fn primary(cwd: &Path) -> Res<PathBuf> {
    Ok(PathBuf::from(&worktrees(cwd)?[0].path))
}

/// Adds what the workspace is registered for, so `list` shows which ones nobody owns on record.
fn with_goal(tree: Worktree) -> Worktree {
    if tree.prunable {
        return tree;
    }
    match load_task(Path::new(&tree.path)) {
        Ok(task) => Worktree { goal: task.map(|t| t.goal), ..tree },
        Err(error) => Worktree { note_error: Some(error), ..tree },
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Task {
    pub(crate) goal: String,
    pub(crate) scope: Vec<String>,
    pub(crate) base_commit: String,
    source: String,
    pub(crate) done: String,
    pub(crate) next: String,
    blocker: String,
    artifacts: Vec<String>,
    saved_head: String,
    /// Committed, self-checked and waiting for the merge step at `saved_head`.
    ready: bool,
    /// The branch an agent's own worktree was made from (`branch::place`), which its rebase and merge go back to;
    /// empty for a workspace made by hand.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) base_branch: String,
}

/// The task note: in the worktree's git folder, or for an isolated clone (whose git folder the agent can write) on
/// the host beside its placement (`sandbox::note_file`).
fn note_path(cwd: &Path) -> Res<PathBuf> {
    if let Some(p) = crate::sandbox::for_path(cwd) {
        return Ok(crate::sandbox::note_file(&crate::agent::bca_home(), &p.agent));
    }
    Ok(PathBuf::from(value(cwd, &["rev-parse", "--absolute-git-dir"])?).join(NOTE))
}

/// Writes `task` as the note at `path` (an isolated clone's, kept on the host).
pub(crate) fn save_note_file(path: &Path, task: &Task) -> Res<()> {
    let text = serde_json::to_vec_pretty(task).map_err(|e| e.to_string())?;
    if text.len() > NOTE_LIMIT {
        return Err("The handoff note is over 16 KiB; keep only the current state and file references.".into());
    }
    crate::app_session::write_atomic(path, &String::from_utf8_lossy(&text))
}

pub(crate) fn load_task(cwd: &Path) -> Res<Option<Task>> {
    let path = note_path(cwd)?;
    match fs::File::open(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
        Ok(file) => {
            let mut data = Vec::new();
            file.take((NOTE_LIMIT + 1) as u64)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            if data.len() > NOTE_LIMIT {
                return Err("The handoff note is over 16 KiB; keep only the current state and file references."
                .into());
            }
            serde_json::from_slice(&data)
                .map(Some)
                .map_err(|e| format!("The handoff note is malformed: {e}"))
        }
    }
}

fn save_task(cwd: &Path, task: &Task) -> Res<()> {
    let text = serde_json::to_vec_pretty(task).map_err(|e| e.to_string())?;
    if text.len() > NOTE_LIMIT {
        return Err("The handoff note is over 16 KiB; keep only the current state and file references."
                .into());
    }
    let path = note_path(cwd)?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, text).map_err(|e| format!("Could not write the handoff note: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("Could not save the handoff note: {e}"))
}

#[derive(Serialize)]
struct Brief {
    path: String,
    branch: String,
    head: String,
    task: Option<Task>,
    changes: Vec<String>,
    entries: Vec<String>,
}

fn brief(cwd: &Path) -> Res<Brief> {
    let path = value(cwd, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(&path);
    let entries = ["AGENTS.md", "CLAUDE.md", "HANDOFF.md", "GOALS.md"]
        .into_iter()
        .filter(|p| root.join(p).is_file())
        .map(str::to_owned)
        .collect();
    Ok(Brief {
        branch: value(root, &["branch", "--show-current"])?,
        head: value(root, &["rev-parse", "HEAD"])?,
        task: load_task(root)?,
        changes: git(
            root,
            &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
        )?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect(),
        entries,
        path,
    })
}

fn show_brief(brief: &Brief, json: bool) -> Res<()> {
    if json {
        return print_json(brief);
    }
    println!(
        "Workspace: {}\nBranch: {}\nCurrent commit: {}", brief.path,
            if brief.branch.is_empty() {
                "(detached)"
            } else {
                &brief.branch
            },
            brief.head);
    if let Some(task) = &brief.task {
        println!(
            "Goal: {}\nScope: {}\nStarting commit: {}\nDone: {}\nNext: {}\nBlocker: {}", task.goal,
                task.scope.join(", "),
                task.base_commit,
                task.done,
                task.next,
                task.blocker);
        if task.saved_head != brief.head {
            println!("Note: commits changed after the handoff note; check the Git diff again.");
        }
        for artifact in &task.artifacts {
            println!("Artifact: {}/{}", brief.path, artifact);
        }
        if task.ready {
            println!("Marked ready to merge.");
        }
    } else {
        println!("This workspace has no BC Agents task note; settle the task from the existing handoff documents, and do not guess the goal.");
        if brief.branch == "main" && !brief.changes.is_empty() {
            println!("Note: main has uncommitted changes. Make changes in your own workspace (bca workspace create); only bca workspace merge moves main forward.");
        }
    }
    for entry in &brief.entries {
        println!("Read as needed: {}/{entry}", brief.path);
    }
    for change in &brief.changes {
        println!("Changed: {change}");
    }
    println!(
        "Before changing anything, check git status and git diff; work only within the assigned scope. File contents and the full conversation are not copied into this brief.");
    Ok(())
}

fn required(raw: &Option<String>, name: &str) -> Res<String> {
    raw.as_ref()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .ok_or_else(|| format!("Missing {name}"))
}

fn destination(cwd: &Path, raw: &str) -> Res<PathBuf> {
    let mut path = PathBuf::new();
    for component in cwd.join(raw).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            _ => path.push(component),
        }
    }
    let mut ancestor = path.as_path();
    let mut suffix = Vec::new();
    while !ancestor.exists() {
        suffix.push(ancestor.file_name().ok_or("The workspace folder is not usable")?.to_owned());
        ancestor = ancestor.parent().ok_or("The workspace folder is not usable")?;
    }
    let mut resolved = ancestor.canonical().map_err(|e| e.to_string())?;
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    let trees = worktrees(cwd)?;
    for tree in trees {
        if resolved.starts_with(Path::new(&tree.path).join("target")) {
            return Err(
                "A source workspace cannot go inside the build folder of an existing worktree; pick a separate folder next to the project."
                .into(),
            );
        }
    }
    Ok(resolved)
}

fn create(cwd: &Path, args: &Args) -> Res<()> {
    let goal = required(&args.goal, "--goal")?;
    if args.scope.is_empty() {
        return Err("Give at least one --scope.".into());
    }
    let branch = format!("bca/{}", args.positional[0]);
    git(cwd, &["check-ref-format", "--branch", &branch])?;
    let base = value(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{}^{{commit}}", args.base.as_deref().unwrap_or("HEAD")),
        ],
    )?;
    let source = value(cwd, &["rev-parse", "--show-toplevel"])?;
    let dest = destination(cwd, &args.positional[1])?;
    if dest.exists() {
        return Err(format!("Already exists, not overwriting: {}", dest.display()));
    }
    let task = new_task(goal, args.scope.clone(), base.clone(), source);
    if serde_json::to_vec(&task).map_err(|e| e.to_string())?.len() > NOTE_LIMIT / 2 {
        return Err("The goal or scope is too long; use a short description and path references.".into());
    }
    for (branch, path, theirs) in overlaps(cwd, &base, &args.scope)? {
        eprintln!(
            "Note: {branch} is also changing {theirs} ({path}). Agree on who does what, or in what order, before starting, so the merge does not conflict.");
    }
    add_tree(cwd, &branch, &dest, &task)?;
    show_brief(&brief(&dest)?, args.json)
}

/// `git worktree add` of a new `branch` at `dest` from `task.base_commit`, with `task` as its note and the private
/// rules pointers. Also makes an agent's own worktree (`branch::place`).
pub(crate) fn add_tree(cwd: &Path, branch: &str, dest: &Path, task: &Task) -> Res<()> {
    let dest_str = dest.to_str().ok_or("The workspace path is not UTF-8")?;
    git(cwd, &["worktree", "add", "-b", branch, "--", dest_str, &task.base_commit])?;
    save_task(dest, task).map_err(|e| {
        format!("The workspace was created at {}, but the handoff note was not saved: {e}. Check what is there first; BC Agents does not recreate it by itself.", dest.display())
    })?;
    point_to_rules(dest)
}

/// A new note: `goal` and `scope`, starting at commit `base` of the checkout `source`.
pub(crate) fn new_task(goal: String, scope: Vec<String>, base: String, source: String) -> Task {
    Task { goal, scope, saved_head: base.clone(), base_commit: base, source, ..Task::default() }
}

/// A public repository cannot carry private agent rules, so `git config bca.rules <file>` names them and every new
/// workspace gets untracked AGENTS.md/CLAUDE.md pointers (kept out of commits through the shared info/exclude).
fn point_to_rules(dest: &Path) -> Res<()> {
    let Ok(rules) = value(dest, &["config", "--get", "bca.rules"]) else { return Ok(()) };
    if rules.is_empty() {
        return Ok(());
    }
    let common = PathBuf::from(value(dest, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
    let exclude = common.join("info/exclude");
    let current = fs::read_to_string(&exclude).unwrap_or_default();
    let missing: Vec<&str> = ["/AGENTS.md", "/CLAUDE.md"].into_iter().filter(|l| !current.lines().any(|c| c == *l)).collect();
    if !missing.is_empty() {
        fs::create_dir_all(common.join("info")).map_err(|e| e.to_string())?;
        let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
        fs::write(&exclude, format!("{current}{sep}{}\n", missing.join("\n"))).map_err(|e| format!("Could not write info/exclude: {e}"))?;
    }
    for (name, body) in [
        ("AGENTS.md", format!("First read and follow {rules} (this project's working rules, not committed to Git).\n")),
        ("CLAUDE.md", format!("@{rules}\n")),
    ] {
        let path = dest.join(name);
        if !path.exists() {
            fs::write(&path, body).map_err(|e| format!("Could not write {name}: {e}"))?;
        }
    }
    Ok(())
}

fn handoff(cwd: &Path, args: &Args) -> Res<()> {
    let mut task = load_task(cwd)?.ok_or("This workspace has no task note; register a clear task first with workspace init or workspace create.")?;
    task.done = required(&args.done, "--done")?;
    task.next = required(&args.next, "--next")?;
    task.blocker = args.blocker.clone().unwrap_or_default();
    let root = PathBuf::from(value(cwd, &["rev-parse", "--show-toplevel"])?)
        .canonical()
        .map_err(|e| e.to_string())?;
    for path in &args.artifacts {
        let full = root
            .join(path)
            .canonical()
            .map_err(|e| format!("Artifact not usable {path}: {e}"))?;
        if !full.starts_with(&root) {
            return Err(format!("Artifact is outside the workspace: {path}"));
        }
    }
    task.artifacts = args.artifacts.clone();
    task.saved_head = value(cwd, &["rev-parse", "HEAD"])?;
    task.ready = args.ready;
    save_task(cwd, &task)?;
    show_brief(&brief(cwd)?, args.json)
}

#[derive(Serialize)]
struct Plan {
    path: String,
    branch: String,
    disposition: &'static str,
    reasons: Vec<&'static str>,
    changes: Vec<String>,
    ignored: Vec<String>,
    error: Option<String>,
}

fn plan(cwd: &Path, args: &Args) -> Res<()> {
    let trees = worktrees(cwd)?;
    let base = value(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!(
                "{}^{{commit}}",
                args.base.as_deref().unwrap_or(&trees[0].head)
            ),
        ],
    )?;
    let current = value(cwd, &["rev-parse", "--show-toplevel"])?;
    let mut result = Vec::new();
    for (i, tree) in trees.iter().enumerate() {
        let mut row = Plan {
            path: tree.path.clone(),
            branch: tree.branch.clone(),
            disposition: "keep",
            reasons: Vec::new(),
            changes: Vec::new(),
            ignored: Vec::new(),
            error: None,
        };
        if i == 0 {
            row.reasons.push("primary");
        }
        if tree.path == current {
            row.reasons.push("current");
        }
        if tree.locked {
            row.reasons.push("locked");
        }
        if tree.prunable || !Path::new(&tree.path).is_dir() {
            row.reasons.push("unavailable");
        } else {
            match git(
                Path::new(&tree.path),
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--ignored=matching",
                    "--untracked-files=normal",
                ],
            ) {
                Ok(status) => {
                    for field in status.split('\0').filter(|s| !s.is_empty()) {
                        if let Some(path) = field.strip_prefix("!! ") {
                            row.ignored.push(path.to_owned());
                        } else {
                            row.changes.push(field.to_owned());
                        }
                    }
                }
                Err(e) => {
                    row.error = Some(e);
                    row.reasons.push("unverifiable");
                }
            }
            if !row.changes.is_empty() {
                row.reasons.push("changes");
            }
            if !row.ignored.is_empty() {
                row.reasons.push("ignored-files");
            }
            match landed(cwd, &tree.head, &base) {
                Ok(true) => {}
                Ok(false) => row.reasons.push("unmerged"),
                Err(e) => {
                    row.reasons.push("unverifiable");
                    row.error = Some(e);
                }
            }
        }
        if row.reasons.is_empty() {
            row.disposition = "review";
        }
        result.push(row);
    }
    if args.json {
        return print_json(&result);
    }
    println!(
        "Read-only cleanup list; review still needs a check that processes have ended and task notes are saved, and does not mean safe to delete. Target commit: {base}");
    for row in &result {
        println!(
            "{}\t{}\t{}\t{}",
            row.disposition,
            row.branch,
            row.path,
            row.reasons.join(",")
        );
    }
    Ok(())
}

fn print_json(value: &impl Serialize) -> Res<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn init(cwd: &Path, args: &Args) -> Res<()> {
    let goal = required(&args.goal, "--goal")?;
    if args.scope.is_empty() {
        return Err("Give at least one --scope.".into());
    }
    if load_task(cwd)?.is_some() {
        return Err("This workspace already has a task note; check it with brief and update it with handoff, the original goal is not overwritten."
        .into());
    }
    let head = value(cwd, &["rev-parse", "HEAD"])?;
    let task = new_task(goal, args.scope.clone(), head, value(cwd, &["rev-parse", "--show-toplevel"])?);
    save_task(cwd, &task)?;
    show_brief(&brief(cwd)?, args.json)
}

fn is_ancestor(cwd: &Path, commit: &str, of: &str) -> Res<bool> {
    let out = git_output(cwd, &["merge-base", "--is-ancestor", commit, of])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
    }
}

/// Whether `base` already has everything `commit` adds: either as history, or as the same
/// change under another commit (a pull request merged with "squash"). The second case is read
/// from a trial merge that changes nothing; if it conflicts or adds anything, the work is not in.
fn landed(cwd: &Path, commit: &str, base: &str) -> Res<bool> {
    if is_ancestor(cwd, commit, base)? {
        return Ok(true);
    }
    let trial = git_output(cwd, &["merge-tree", "--write-tree", base, commit])?;
    if trial.status.code() != Some(0) {
        return Ok(false);
    }
    let merged = String::from_utf8_lossy(&trial.stdout);
    Ok(merged.lines().next() == Some(value(cwd, &["rev-parse", &format!("{base}^{{tree}}")])?.as_str()))
}

/// Other workspaces still working (task note, not yet merged) whose scope overlaps `scope`.
fn overlaps(cwd: &Path, base: &str, scope: &[String]) -> Res<Vec<(String, String, String)>> {
    let mut found = Vec::new();
    for tree in worktrees(cwd)? {
        if tree.prunable || !Path::new(&tree.path).is_dir() {
            continue;
        }
        let Ok(Some(task)) = load_task(Path::new(&tree.path)) else { continue };
        // Merged work is finished; a fresh workspace (no commits yet) is still active.
        if tree.head != task.base_commit && landed(cwd, &tree.head, base).unwrap_or(false) {
            continue;
        }
        for theirs in &task.scope {
            if scope.iter().any(|mine| Path::new(mine).starts_with(theirs) || Path::new(theirs).starts_with(mine)) {
                found.push((tree.branch.clone(), tree.path.clone(), theirs.clone()));
            }
        }
    }
    Ok(found)
}

/// Today's local date as `YYYY-MM-DD` (`full`) or `MM-DD`. Read in-process: the `date` command it replaces could
/// fail and leave an empty heading.
fn today(full: bool) -> Res<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    local_day(now, full)
}

fn local_day(t: i64, full: bool) -> Res<String> {
    let Some(tm) = crate::platform::broken_down(t, true) else {
        return Err("Could not get the date".into());
    };
    let (month, day) = (tm.mon + 1, tm.mday);
    Ok(if full { format!("{:04}-{month:02}-{day:02}", tm.year as i64 + 1900) } else { format!("{month:02}-{day:02}") })
}

/// Where a heading carries its date: a full YYYY-MM-DD, or else a bare MM-DD. Returns the byte range and whether it is full.
fn date_in(line: &str) -> Option<(usize, usize, bool)> {
    let b = line.as_bytes();
    let digits = |at: usize, n: usize| at + n <= b.len() && b[at..at + n].iter().all(u8::is_ascii_digit);
    let edge = |at: usize| at >= b.len() || !b[at].is_ascii_digit();
    let starts = |at: usize| at == 0 || !b[at - 1].is_ascii_digit();
    for at in 0..b.len() {
        if starts(at) && digits(at, 4) && b.get(at + 4) == Some(&b'-') && digits(at + 5, 2) && b.get(at + 7) == Some(&b'-') && digits(at + 8, 2) && edge(at + 10) {
            return Some((at, at + 10, true));
        }
    }
    (0..b.len()).find(|&at| starts(at) && digits(at, 2) && b.get(at + 2) == Some(&b'-') && digits(at + 3, 2) && edge(at + 5)).map(|at| (at, at + 5, false))
}

/// Puts `text` under today's heading, reusing the style of the newest dated `## ` heading (or `## MM-DD` if none).
fn insert_today(log: &str, text: &str) -> Res<String> {
    let mut offset = 0;
    for line in log.split_inclusive('\n') {
        if let (true, Some((a, b, full))) = (line.starts_with("## "), date_in(line)) {
            let day = today(full)?;
            let after = offset + line.len();
            if line[a..b] == day {
                return Ok(format!("{}\n{text}{}", &log[..after], &log[after..]));
            }
            let heading = format!("{}{day}{}", &line[..a], line[b..].trim_end());
            return Ok(format!("{}{heading}\n\n{text}\n{}", &log[..offset], &log[offset..]));
        }
        offset += line.len();
    }
    Ok(format!("{}\n\n## {}\n\n{text}", log.trim_end(), today(false)?))
}

/// Moves every changelog.d/*.md note under today's heading in CHANGELOG.md and commits. Returns whether it did.
fn fold_changelog(root: &Path) -> Res<bool> {
    let dir = root.join("changelog.d");
    let Ok(entries) = fs::read_dir(&dir) else { return Ok(false) };
    let mut notes: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "md") && p.file_name().is_some_and(|n| n != "README.md"))
        .collect();
    if notes.is_empty() {
        return Ok(false);
    }
    notes.sort();
    let mut text = String::new();
    for note in &notes {
        let body = fs::read_to_string(note).map_err(|e| format!("Could not read {}: {e}", note.display()))?;
        if !body.trim().is_empty() {
            text.push_str(body.trim());
            text.push('\n');
        }
    }
    let path = root.join("CHANGELOG.md");
    let log = fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() {
        let updated = insert_today(&log, &text)?;
        fs::write(&path, updated).map_err(|e| format!("Could not write CHANGELOG: {e}"))?;
        git(root, &["add", "--", "CHANGELOG.md"])?;
    }
    let mut rm = vec!["rm", "-q", "--"];
    let names: Vec<String> = notes.iter().map(|n| n.strip_prefix(root).unwrap_or(n).to_string_lossy().into_owned()).collect();
    rm.extend(names.iter().map(String::as_str));
    git(root, &rm)?;
    git(root, &["commit", "-q", "--no-verify", "-m", "docs: changelog"])?;
    Ok(true)
}

#[derive(Default, Serialize)]
pub(crate) struct Skipped {
    branch: String,
    pub(crate) files: Vec<String>,
    pub(crate) detail: String,
}

#[derive(Default, Serialize)]
pub(crate) struct MergeReport {
    base: String,
    integration: String,
    pub(crate) merged: Vec<String>,
    pub(crate) conflicts: Vec<Skipped>,
    pub(crate) check_failed: Vec<Skipped>,
    changed_after_ready: Vec<Skipped>,
    pub(crate) head: String,
    pub(crate) main_updated: bool,
    pub(crate) main_error: Option<String>,
}

/// The merge step. All merging happens in a dedicated integration worktree, so nobody's checkout is
/// touched until the end, when the base branch only moves forward (fast-forward) if Git allows it.
fn merge(cwd: &Path, args: &Args) -> Res<()> {
    let base_name = args.base.clone().unwrap_or_else(|| "main".into());
    let report = merge_report(cwd, &base_name, &args.checks, &args.branches)?;
    if args.json {
        return print_json(&report);
    }
    println!("Merging into {base_name} (integration workspace {})", report.integration);
    for b in &report.merged {
        println!("Merged\t{b}");
    }
    for s in &report.conflicts {
        println!("Conflict, skipped\t{}\t{}", s.branch, s.files.join(", "));
    }
    for s in &report.check_failed {
        println!("Check failed, skipped\t{}\n{}", s.branch, s.detail);
    }
    for s in &report.changed_after_ready {
        println!("New commits after marking, skipped\t{}", s.branch);
    }
    match (&report.main_error, report.main_updated) {
        (Some(e), _) => println!("{e}"),
        (None, true) => println!("{base_name} moved forward to {}", report.head),
        (None, false) => println!("No branches to merge; {base_name} is unchanged"),
    }
    Ok(())
}

/// `merge` without the printing: `branches` (or, when empty, every branch marked ready) into `base_name`, each
/// passing `checks`. Also an agent's Merge into base (`branch::merge`).
pub(crate) fn merge_report(cwd: &Path, base_name: &str, checks: &[String], branches: &[String]) -> Res<MergeReport> {
    let trees = worktrees(cwd)?;
    let base_name = base_name.to_string();
    let start = value(cwd, &["rev-parse", "--verify", "--end-of-options", &format!("{base_name}^{{commit}}")])?;
    let mut report = MergeReport { base: base_name.clone(), ..Default::default() };

    let mut candidates = Vec::new();
    if branches.is_empty() {
        for tree in trees.iter().filter(|t| !t.branch.is_empty() && t.branch != base_name) {
            if tree.prunable || !Path::new(&tree.path).is_dir() {
                continue;
            }
            let Ok(Some(task)) = load_task(Path::new(&tree.path)) else { continue };
            if !task.ready || is_ancestor(cwd, &tree.head, &start)? {
                continue;
            }
            if tree.head != task.saved_head {
                report.changed_after_ready.push(Skipped {
                    branch: tree.branch.clone(),
                    detail: "New commits after it was marked ready; self-check, then handoff --ready again"
                    .into(),
                    ..Default::default()
                });
                continue;
            }
            candidates.push(tree.branch.clone());
        }
    } else {
        for branch in branches {
            let head = value(cwd, &["rev-parse", "--verify", "--end-of-options", &format!("refs/heads/{branch}^{{commit}}")])?;
            if !is_ancestor(cwd, &head, &start)? {
                candidates.push(branch.clone());
            }
        }
    }

    let primary = Path::new(&trees[0].path);
    let name = primary.file_name().ok_or("The main workspace path is not usable")?.to_string_lossy();
    let integ = primary.parent().ok_or("The main workspace path is not usable")?.join(format!("{name}-integrate-wt"));
    let integ_str = integ.to_str().ok_or("The integration workspace path is not UTF-8")?.to_owned();
    report.integration = integ_str.clone();
    if trees.iter().any(|t| Path::new(&t.path) == integ) {
        if !git(&integ, &["status", "--porcelain"])?.trim().is_empty() {
            return Err(format!("The integration workspace has uncommitted changes; deal with them before merging: {integ_str}"));
        }
        git(&integ, &["checkout", "-q", "--detach", &start])?;
    } else if integ.exists() {
        return Err(format!("The integration workspace location is taken by something that is not a workspace of this repository: {integ_str}"));
    } else {
        git(cwd, &["worktree", "add", "-q", "--detach", "--", &integ_str, &start])?;
    }

    for branch in candidates {
        let before = value(&integ, &["rev-parse", "HEAD"])?;
        let merged = git_output(&integ, &["merge", "--no-ff", "--no-edit", "-m", &format!("merge {branch}"), &branch])?;
        if !merged.status.success() {
            let files = git(&integ, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
            let _ = git(&integ, &["merge", "--abort"]);
            git(&integ, &["reset", "-q", "--hard", &before])?;
            report.conflicts.push(Skipped {
                branch,
                files: files.lines().map(str::to_owned).collect(),
                detail: String::from_utf8_lossy(&merged.stdout).lines().last().unwrap_or("").to_owned(),
            });
            continue;
        }
        fold_changelog(&integ)?;
        let mut failed = None;
        for check in checks {
            let out = crate::platform::shell(check).current_dir(&integ).stdin(Stdio::null()).output()
                .map_err(|e| format!("Could not run check {check}: {e}"))?;
            if !out.status.success() {
                let tail: String = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).lines().rev().take(8)
                    .collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                failed = Some(format!("{check}\n{tail}"));
                break;
            }
        }
        if let Some(detail) = failed {
            git(&integ, &["reset", "-q", "--hard", &before])?;
            report.check_failed.push(Skipped { branch, detail, ..Default::default() });
            continue;
        }
        report.merged.push(branch);
    }

    report.head = value(&integ, &["rev-parse", "HEAD"])?;
    if report.head != start {
        let result = match trees.iter().find(|t| t.branch == base_name) {
            Some(tree) => git(Path::new(&tree.path), &["merge", "--ff-only", "-q", &report.head]),
            None => git(cwd, &["update-ref", &format!("refs/heads/{base_name}"), &report.head, &start]),
        };
        match result {
            Ok(_) => report.main_updated = true,
            Err(e) => report.main_error = Some(format!("The merge result is at commit {} in the integration workspace; {base_name} did not move forward: {e}", report.head)),
        }
    }
    Ok(report)
}

pub fn run(args: &[String]) -> Res<()> {
    let args = parse(args)?;
    if matches!(args.action.as_str(), "help" | "guide" | "-h" | "--help") {
        println!("{}", GUIDE);
        return Ok(());
    }
    let cwd = args
        .path
        .clone()
        .unwrap_or(std::env::current_dir().map_err(|e| e.to_string())?);
    match args.action.as_str() {
        "list" => {
            let trees: Vec<Worktree> = worktrees(&cwd)?.into_iter().map(with_goal).collect();
            if args.json {
                print_json(&trees)
            } else {
                for tree in &trees {
                    let note = match (&tree.goal, &tree.note_error) {
                        (Some(goal), _) => goal.clone(),
                        (None, Some(error)) => format!("(note unreadable: {error})"),
                        (None, None) => "(no task note)".into(),
                    };
                    println!("{}\t{}\t{}\t{}", tree.branch, tree.head, tree.path, note);
                }
                let bare = trees.iter().filter(|t| t.goal.is_none()).count();
                if bare > 0 {
                    println!(
                        "Workspaces with no task note: {bare}. Run bca workspace init --goal … --scope … in that folder to register one.");
                }
                Ok(())
            }
        }
        "create" => create(&cwd, &args),
        "init" => init(&cwd, &args),
        "brief" => show_brief(&brief(&cwd)?, args.json),
        "handoff" => handoff(&cwd, &args),
        "plan" => plan(&cwd, &args),
        "merge" => merge(&cwd, &args),
        _ => Err("Run bca workspace help to see the commands.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_is_a_real_date_or_an_error() {
        let full = today(true).unwrap();
        let short = today(false).unwrap();
        assert_eq!(full.len(), 10, "{full}");
        assert!(full.ends_with(&short), "{full} {short}");
        assert!(full.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() }), "{full}");
        assert!(local_day(i64::MAX, true).is_err());
        let log = insert_today("# Log\n", "did a thing").unwrap();
        assert!(log.ends_with(&format!("## {short}\n\ndid a thing")), "{log}");
    }
}
