//! One Git worktree and branch per agent, and what can be done with that branch: commit, rebase on its base, push,
//! open a pull request, merge back, discard. Plain `git` and `gh` commands; the task note and the merge step are
//! `workspace`'s. `bca git <action> <conversation>` runs the same actions from a terminal (or from a lead agent).
//!
//! An agent started with [`Place::Worktree`] in a Git project works in `<repo-parent>/<repo>-wt/<task>-<agent>` on
//! branch `bca/<task>/<agent>`, made from the project's current commit; its task note records the branch it came
//! from (`base_branch`), which rebase and merge go back to. A folder that is not in a Git repository, or one without
//! a commit yet, is used as it is.

use crate::agent::{self, Res};
use crate::workspace::{self, value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where a new agent works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// In the folder it was started in.
    Here,
    /// In a worktree of its own, named after the task (when there is one) and the agent.
    Worktree { task: Option<String> },
    /// In a standalone clone of its own at the same place, run inside a Docker container (`sandbox`).
    Isolated { task: Option<String> },
}

/// An agent's own worktree, made by [`place`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// Where the agent starts: the worktree, or the same subfolder in it when the project is one.
    pub cwd: PathBuf,
    /// The worktree's top folder.
    pub root: PathBuf,
    pub branch: String,
}

/// `raw` as a branch and folder part: lowercase ASCII letters and digits, anything else one `-`, at most 40.
pub fn slug(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(40);
    out.trim_end_matches('-').to_string()
}

/// Makes `agent`'s own worktree for a project folder; `Ok(None)` when `project` is not in a Git repository or that
/// has no commit yet, so the agent works in the folder itself. Taken folders and branches get `-2`, `-3`, ….
pub fn place(project: &Path, task: Option<&str>, agent: &str) -> Res<Option<Placed>> {
    place_on(project, None, task, agent)
}

/// [`place`], with the new branch made from branch `from` (which rebase and merge then go back to) instead of the
/// project's current commit: a goal's sub-goal starts on its run branch (`goals`).
pub fn place_on(project: &Path, from: Option<&str>, task: Option<&str>, agent: &str) -> Res<Option<Placed>> {
    let Ok(top) = value(project, &["rev-parse", "--show-toplevel"]) else { return Ok(None) };
    let start = from.map_or_else(|| "HEAD^{commit}".to_string(), |b| format!("refs/heads/{b}^{{commit}}"));
    let Ok(base) = value(project, &["rev-parse", "--verify", "--quiet", &start]) else {
        return match from {
            Some(b) => Err(format!("There is no branch {b} to start from")),
            None => Ok(None),
        };
    };
    let prefix = value(project, &["rev-parse", "--show-prefix"])?;
    let base_branch = match from {
        Some(b) => b.to_string(),
        None => value(project, &["branch", "--show-current"])?,
    };
    let top = PathBuf::from(top);
    let goal = task.map(str::trim).filter(|t| !t.is_empty()).map_or_else(|| format!("Work of {agent}"), str::to_string);
    let scope = vec![if prefix.is_empty() { ".".to_string() } else { prefix.trim_end_matches('/').to_string() }];
    let (root, branch) = free_slot(&top, task, agent)?;
    let mut note = workspace::new_task(goal, scope, base.clone(), top.to_string_lossy().into_owned());
    note.base_branch = if base_branch.is_empty() { base } else { base_branch };
    workspace::add_tree(&top, &branch, &root, &note)?;
    Ok(Some(Placed { cwd: root.join(&prefix), root, branch }))
}

/// The first free folder and branch for `agent`'s own worktree (or isolated clone) of the repository at `top`:
/// `<repo-parent>/<repo>-wt/<task>-<agent>` on `bca/<task>/<agent>`, taken ones getting `-2`, `-3`, …. The
/// `<repo>-wt` folder is created.
pub(crate) fn free_slot(top: &Path, task: Option<&str>, agent: &str) -> Res<(PathBuf, String)> {
    let name = top.file_name().ok_or("The repository folder has no name")?.to_string_lossy().into_owned();
    let folder = top.parent().ok_or("The repository has no parent folder")?.join(format!("{name}-wt"));
    let (stem, branch_stem) = match task.map(slug).filter(|t| !t.is_empty()) {
        Some(t) => (format!("{t}-{agent}"), format!("bca/{t}/{agent}")),
        None => (agent.to_string(), format!("bca/{agent}")),
    };
    for n in 1..100 {
        let suffix = if n == 1 { String::new() } else { format!("-{n}") };
        let (root, branch) = (folder.join(format!("{stem}{suffix}")), format!("{branch_stem}{suffix}"));
        if root.exists() || value(top, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok() {
            continue;
        }
        value(top, &["check-ref-format", "--branch", &branch])?;
        std::fs::create_dir_all(&folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
        return Ok((root, branch));
    }
    Err(format!("No free worktree folder for {stem} in {}", folder.display()))
}

/// Undoes [`place`] after the agent could not start: the worktree and its new, empty branch go.
pub fn unplace(placed: &Placed) {
    if let Ok(main) = workspace::primary(&placed.root) {
        let _ = value(&main, &["worktree", "remove", "--force", &placed.root.to_string_lossy()]);
        let _ = value(&main, &["branch", "-D", &placed.branch]);
    }
}

/// What the sidebar shows for a conversation's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
    pub branch: String,
    /// What `ahead`/`behind` count against: the base of an own worktree, else the upstream (if any).
    pub base: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// A worktree made for this agent: the branch actions apply.
    pub own: bool,
    /// The branch has an upstream (it was pushed).
    pub pushed: bool,
}

/// The branch of `cwd` and how far it is from its base: a few quick `git` reads, `None` outside a repository (or on
/// a detached HEAD).
pub fn info(cwd: &Path) -> Option<BranchInfo> {
    if let Some(p) = crate::sandbox::for_path(cwd) {
        return isolated_info(&p);
    }
    let branch = value(cwd, &["branch", "--show-current"]).ok().filter(|b| !b.is_empty())?;
    let upstream = value(cwd, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]).ok().filter(|u| !u.is_empty());
    let own = workspace::load_task(cwd).ok().flatten().map(|t| t.base_branch).filter(|b| !b.is_empty());
    let base = own.clone().or_else(|| upstream.clone());
    let (behind, ahead) = base
        .as_ref()
        .and_then(|b| value(cwd, &["rev-list", "--left-right", "--count", &format!("{b}...HEAD")]).ok())
        .and_then(|counts| {
            let mut n = counts.split_whitespace().map(|x| x.parse::<u32>().ok());
            Some((n.next()??, n.next()??))
        })
        .unwrap_or((0, 0));
    Some(BranchInfo { branch, base, ahead, behind, own: own.is_some(), pushed: upstream.is_some() })
}

/// [`info`] for an isolated clone: counted against its copy of the base (`refs/bca/base`); pushed means the host
/// repository's branch has an upstream.
fn isolated_info(p: &crate::sandbox::Placement) -> Option<BranchInfo> {
    let branch = value(&p.clone, &["branch", "--show-current"]).ok().filter(|b| !b.is_empty())?;
    let (behind, ahead) = value(&p.clone, &["rev-list", "--left-right", "--count", "refs/bca/base...HEAD"])
        .ok()
        .and_then(|counts| {
            let mut n = counts.split_whitespace().map(|x| x.parse::<u32>().ok());
            Some((n.next()??, n.next()??))
        })
        .unwrap_or((0, 0));
    let pushed = value(&p.repo, &["rev-parse", "--abbrev-ref", &format!("refs/heads/{}@{{upstream}}", p.branch)]).is_ok();
    Some(BranchInfo { branch, base: Some(p.base.clone()), ahead, behind, own: true, pushed })
}

// ---- Running git and gh -----------------------------------------------------------------------------------------

/// What a command printed, and whether it succeeded.
struct Ran {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// `program args` in `cwd`, never asking on a terminal, killed after `timeout`.
fn run(program: &str, cwd: &Path, args: &[&str], timeout: Duration) -> Res<Ran> {
    let mut cmd = if program == "git" { crate::sandbox::git_command(cwd)? } else { crate::platform::command(program) };
    cmd.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1");
    let limits = crate::subprocess::Limits { timeout, max_bytes: 4 << 20, own_group: true };
    let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| format!("Could not start {program}: {e}"))?;
    if out.timed_out() {
        return Err(format!("{program} {} took longer than {} s and was stopped", args.first().unwrap_or(&""), timeout.as_secs()));
    }
    Ok(Ran {
        ok: out.status.is_some_and(|s| s.success()),
        stdout: String::from_utf8_lossy(&out.stdout).trim().to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
    })
}

/// [`run`] that must succeed: its trimmed output, or the command's own error text.
pub(crate) fn must(program: &str, cwd: &Path, args: &[&str], timeout: Duration) -> Res<String> {
    let ran = run(program, cwd, args, timeout)?;
    if ran.ok {
        Ok(ran.stdout)
    } else {
        let why = if ran.stderr.is_empty() { &ran.stdout } else { &ran.stderr };
        Err(format!("{program} {}: {why}", args.first().unwrap_or(&"")))
    }
}

const QUICK: Duration = Duration::from_secs(30);
/// Commit hooks and checks the repository runs may take a while.
const SLOW: Duration = Duration::from_secs(600);

/// The GitHub CLI: `BCA_GH` when set (tests), else `gh` on PATH.
pub fn gh_program() -> String {
    std::env::var("BCA_GH").ok().filter(|g| !g.is_empty()).unwrap_or_else(|| "gh".into())
}

/// Why pull requests and CI cannot be followed with `gh`, or `Ok` when they can.
pub fn gh_ready(gh: &str) -> Res<()> {
    let here = std::env::temp_dir();
    match run(gh, &here, &["--version"], QUICK) {
        Ok(ran) if ran.ok => {}
        _ => return Err("The GitHub CLI (gh) is not installed; install it from https://cli.github.com to open pull requests and follow CI.".into()),
    }
    match run(gh, &here, &["auth", "status"], QUICK) {
        Ok(ran) if ran.ok => Ok(()),
        _ => Err("gh is not signed in to GitHub; run gh auth login in a terminal.".into()),
    }
}

// ---- The branch actions -----------------------------------------------------------------------------------------

/// An agent's own worktree, as the actions need it.
struct Target {
    root: PathBuf,
    branch: String,
    base: String,
    note: workspace::Task,
    /// An isolated agent's clone: merges, pushes and pull requests go through the host repository.
    isolated: Option<crate::sandbox::Placement>,
}

impl Target {
    /// The base as the user knows it (an isolated clone compares against `refs/bca/base`, a copy of it).
    fn base_name(&self) -> &str {
        self.isolated.as_ref().map_or(&self.base, |p| &p.base)
    }

    /// Where `gh` and pushes run: the host repository for an isolated clone (`gh` would read the clone's config).
    fn host_dir(&self) -> &Path {
        self.isolated.as_ref().map_or(&self.root, |p| &p.repo)
    }
}

fn target(cwd: &Path) -> Res<Target> {
    if let Some(p) = crate::sandbox::for_path(cwd) {
        let note = workspace::load_task(&p.clone)?.unwrap_or_default();
        let branch = value(&p.clone, &["branch", "--show-current"])?;
        if branch != p.branch {
            return Err(format!("The isolated clone is on {branch:?}, not its branch {}; switch back inside the container first.", p.branch));
        }
        return Ok(Target { root: p.clone.clone(), branch, base: "refs/bca/base".into(), note, isolated: Some(p) });
    }
    let not_own = || format!("{} is not an agent's own worktree (made when a task starts with Own worktree on); the branch actions only work there.", cwd.display());
    let root = PathBuf::from(value(cwd, &["rev-parse", "--show-toplevel"]).map_err(|_| not_own())?);
    let note = workspace::load_task(&root)?.filter(|t| !t.base_branch.is_empty()).ok_or_else(not_own)?;
    let branch = value(&root, &["branch", "--show-current"])?;
    if branch.is_empty() {
        return Err("The worktree is not on a branch (detached HEAD); check it out on its branch first.".into());
    }
    Ok(Target { root, branch, base: note.base_branch.clone(), note, isolated: None })
}

fn changes(root: &Path) -> Res<String> {
    value(root, &["status", "--porcelain", "--untracked-files=normal"])
}

fn ensure_clean(t: &Target, doing: &str) -> Res<()> {
    if changes(&t.root)?.is_empty() {
        Ok(())
    } else {
        Err(format!("{} has uncommitted changes; commit (or discard) them before you {doing}.", t.branch))
    }
}

/// The commit message offered for the worktree's changes: the task's goal, then what changed.
pub fn draft_message(cwd: &Path) -> Res<String> {
    let t = target(cwd)?;
    let stat = value(&t.root, &["diff", "HEAD", "--stat=100"]).unwrap_or_default();
    let added = value(&t.root, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    let mut text = format!("{}\n", t.note.goal.trim());
    if !stat.is_empty() {
        text.push('\n');
        text.push_str(&stat);
        text.push('\n');
    }
    for file in added.lines().take(20) {
        text.push_str(&format!("\nNew: {file}"));
    }
    Ok(text.trim_end().to_string())
}

/// Commits every change in the worktree (new files too) with `message`. Returns what was done.
pub fn commit(cwd: &Path, message: &str) -> Res<String> {
    let t = target(cwd)?;
    if message.trim().is_empty() {
        return Err("The commit message is empty.".into());
    }
    if changes(&t.root)?.is_empty() {
        return Err(format!("Nothing to commit on {}.", t.branch));
    }
    must("git", &t.root, &["add", "-A"], QUICK)?;
    must("git", &t.root, &["commit", "-q", "-m", message.trim()], SLOW)?;
    let head = value(&t.root, &["rev-parse", "--short", "HEAD"])?;
    Ok(format!("Committed {head} on {}.", t.branch))
}

/// Rebases the branch on its base. A conflict stops it and leaves the branch as it was.
pub fn rebase(cwd: &Path) -> Res<String> {
    let t = target(cwd)?;
    ensure_clean(&t, "rebase")?;
    if let Some(p) = &t.isolated {
        crate::sandbox::refresh_base(p)?;
    }
    let ran = run("git", &t.root, &["-c", "core.hooksPath=/dev/null", "rebase", "-q", &t.base], SLOW)?;
    let base = t.base_name();
    if ran.ok {
        return Ok(format!("{} is rebased on {base}.", t.branch));
    }
    let files = value(&t.root, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let _ = value(&t.root, &["rebase", "--abort"]);
    Err(if files.is_empty() {
        format!("The rebase on {base} failed and was undone: {}", ran.stderr)
    } else {
        format!("Rebasing on {base} conflicts in {}; nothing was changed. Ask the agent to rebase and resolve them.", files.lines().collect::<Vec<_>>().join(", "))
    })
}

/// `git push -u origin <branch>`.
pub fn push(cwd: &Path) -> Res<String> {
    let t = target(cwd)?;
    push_target(&t)?;
    Ok(format!("Pushed {} to origin.", t.branch))
}

/// Pushes from the worktree, or for an isolated clone from the host repository after fetching the clone's branch
/// into it: credentials never enter the container.
fn push_target(t: &Target) -> Res<()> {
    if let Some(p) = &t.isolated {
        crate::sandbox::sync_to_host(p)?;
    }
    let dir = t.host_dir();
    if value(dir, &["remote", "get-url", "origin"]).is_err() {
        return Err("This repository has no remote named origin to push to.".into());
    }
    must("git", dir, &["push", "-q", "-u", "origin", &t.branch], SLOW).map(|_| ())
}

/// The pull request's title and body: the task note, then the branch's commits.
fn pr_text(t: &Target) -> Res<(String, String)> {
    let log = value(&t.root, &["log", "--reverse", "--format=%s", &format!("{}..HEAD", t.base)])?;
    let subjects: Vec<&str> = log.lines().collect();
    if subjects.is_empty() {
        return Err(format!("{} has no commits beyond {}; commit first.", t.branch, t.base));
    }
    let goal = t.note.goal.trim();
    let title = if subjects.len() == 1 { subjects[0].to_string() } else { goal.to_string() };
    let mut body = format!("{goal}\n\nScope: {}\n", t.note.scope.join(", "));
    for (label, text) in [("Done", &t.note.done), ("Next", &t.note.next)] {
        if !text.is_empty() {
            body.push_str(&format!("{label}: {text}\n"));
        }
    }
    body.push_str("\nCommits:\n");
    for s in subjects {
        body.push_str(&format!("- {s}\n"));
    }
    Ok((title, body))
}

/// Opens a pull request for the branch into its base (pushing it first); an open one is reused. Returns its URL.
pub fn open_pr(cwd: &Path) -> Res<String> {
    open_pr_with(&gh_program(), cwd)
}

fn open_pr_with(gh: &str, cwd: &Path) -> Res<String> {
    let t = target(cwd)?;
    gh_ready(gh)?;
    let (title, body) = pr_text(&t)?;
    push_target(&t)?;
    create_pr(gh, t.host_dir(), &t.branch, t.base_name(), &title, &body)
}

/// Pushes `branch` of the repository at `repo` to origin and opens a pull request for it into `base` (an open one is
/// reused); the branch need not be checked out anywhere. Returns its URL. A goal's run branch goes this way.
pub fn open_pr_for(repo: &Path, branch: &str, base: &str, title: &str, body: &str) -> Res<String> {
    open_pr_for_with(&gh_program(), repo, branch, base, title, body)
}

fn open_pr_for_with(gh: &str, repo: &Path, branch: &str, base: &str, title: &str, body: &str) -> Res<String> {
    gh_ready(gh)?;
    if value(repo, &["remote", "get-url", "origin"]).is_err() {
        return Err("This repository has no remote named origin to push to.".into());
    }
    must("git", repo, &["push", "-q", "-u", "origin", branch], SLOW)?;
    create_pr(gh, repo, branch, base, title, body)
}

fn create_pr(gh: &str, root: &Path, branch: &str, base: &str, title: &str, body: &str) -> Res<String> {
    let existing = run(gh, root, &["pr", "view", branch, "--json", "url,state"], QUICK)?;
    if existing.ok
        && let Ok(found) = serde_json::from_str::<serde_json::Value>(&existing.stdout)
        && found["state"] == "OPEN"
        && let Some(url) = found["url"].as_str()
    {
        return Ok(url.to_string());
    }
    let out = must(gh, root, &["pr", "create", "--base", base, "--head", branch, "--title", title, "--body", body], QUICK)?;
    Ok(out.lines().rev().find(|l| l.starts_with("http")).unwrap_or(&out).to_string())
}

/// Checks configured for the merge step: `git config --add bca.check '<command>'`, one per line.
pub(crate) fn configured_checks(root: &Path) -> Vec<String> {
    value(root, &["config", "--get-all", "bca.check"]).map(|v| v.lines().map(str::to_string).collect()).unwrap_or_default()
}

/// Merges the branch into its base through `bca workspace merge`'s step (integration worktree, the checks from
/// `bca.check` and `checks`, then a fast-forward of the base), then removes the worktree. The branch stays.
pub fn merge(cwd: &Path, checks: &[String]) -> Res<String> {
    let t = target(cwd)?;
    ensure_clean(&t, "merge")?;
    if let Some(p) = &t.isolated {
        return merge_isolated(&t, p, checks);
    }
    // A project on a detached HEAD gave its commit as the base; merging must not make a branch of that name.
    if value(&t.root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", t.base)]).is_err() {
        return Err(format!("The base {} is not a branch (the project was on a detached HEAD); merge {} by hand.", t.base, t.branch));
    }
    let mut all = configured_checks(&t.root);
    all.extend(checks.iter().cloned());
    let report = workspace::merge_report(&t.root, &t.base, &all, std::slice::from_ref(&t.branch))?;
    if let Some(c) = report.conflicts.first() {
        return Err(format!("{} conflicts with {} in {}; nothing was merged. Rebase on {} first.", t.branch, t.base, c.files.join(", "), t.base));
    }
    if let Some(c) = report.check_failed.first() {
        return Err(format!("A check failed; nothing was merged:\n{}", c.detail));
    }
    if let Some(e) = report.main_error {
        return Err(e);
    }
    let what = if report.merged.is_empty() { format!("{} was already in {}", t.branch, t.base) } else { format!("Merged {} into {}", t.branch, t.base) };
    remove_tree(&t, false)?;
    Ok(format!("{what}; its worktree was removed and the branch kept."))
}

/// An isolated clone's merge: its branch is fetched into the host repository, then merged there by the same step.
/// The repository's configured checks (`bca.check`) are not run: they would run the agent's code on this computer.
/// Checks given explicitly (`--check`) are the user's own choice and do run. Then the clone goes; the branch stays.
fn merge_isolated(t: &Target, p: &crate::sandbox::Placement, checks: &[String]) -> Res<String> {
    if value(&p.repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", p.base)]).is_err() {
        return Err(format!("The base {} is not a branch (the project was on a detached HEAD); merge {} by hand.", p.base, t.branch));
    }
    crate::sandbox::sync_to_host(p)?;
    let report = workspace::merge_report(&p.repo, &p.base, checks, std::slice::from_ref(&t.branch))?;
    if let Some(c) = report.conflicts.first() {
        return Err(format!("{} conflicts with {} in {}; nothing was merged. Rebase on {} first.", t.branch, p.base, c.files.join(", "), p.base));
    }
    if let Some(c) = report.check_failed.first() {
        return Err(format!("A check failed; nothing was merged:\n{}", c.detail));
    }
    if let Some(e) = report.main_error {
        return Err(e);
    }
    let what = if report.merged.is_empty() { format!("{} was already in {}", t.branch, p.base) } else { format!("Merged {} into {}", t.branch, p.base) };
    crate::sandbox::remove_clone(&agent::bca_home(), p)?;
    Ok(format!("{what}; its isolated clone was removed and the branch kept."))
}

/// Removes the worktree (`force`: with its uncommitted changes); `delete_branch` deletes the branch too.
pub fn discard(cwd: &Path, delete_branch: bool, force: bool) -> Res<String> {
    let t = target(cwd)?;
    if let Some(p) = &t.isolated {
        if !force && !changes(&t.root)?.is_empty() {
            return Err(format!("{} has uncommitted changes; commit them, or discard with them (--force).", t.branch));
        }
        crate::sandbox::remove_clone(&agent::bca_home(), p)?;
        let exists = value(&p.repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", t.branch)]).is_ok();
        if delete_branch && exists {
            must("git", &p.repo, &["branch", "-D", &t.branch], QUICK)?;
            return Ok(format!("Removed the isolated clone and deleted {}.", t.branch));
        }
        return Ok(if exists { format!("Removed the isolated clone; {} is kept.", t.branch) } else { "Removed the isolated clone.".into() });
    }
    let main = remove_tree(&t, force)?;
    if delete_branch {
        must("git", &main, &["branch", "-D", &t.branch], QUICK)?;
        return Ok(format!("Removed the worktree and deleted {}.", t.branch));
    }
    Ok(format!("Removed the worktree; {} is kept.", t.branch))
}

/// Returns the main checkout, from where the rest goes on.
fn remove_tree(t: &Target, force: bool) -> Res<PathBuf> {
    let main = workspace::primary(&t.root)?;
    let root = t.root.to_string_lossy();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&root);
    let ran = run("git", &main, &args, QUICK)?;
    if ran.ok {
        Ok(main)
    } else if ran.stderr.contains("modified or untracked") {
        Err(format!("{} has uncommitted changes; commit them, or discard with them (--force).", t.branch))
    } else {
        Err(format!("git worktree remove: {}", ran.stderr))
    }
}

// ---- Pull request and CI -----------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    /// gh's grouping: `pass`, `fail`, `pending`, `skipping` or `cancel`.
    pub bucket: String,
    pub link: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pr {
    pub number: u64,
    pub url: String,
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    pub checks: Vec<Check>,
    pub comments: Vec<Comment>,
}

/// The dot beside a conversation with a pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Ci {
    None,
    Pending,
    Passing,
    Failing,
}

impl Pr {
    pub fn failing(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|c| matches!(c.bucket.as_str(), "fail" | "cancel"))
    }

    pub fn ci(&self) -> Ci {
        if self.failing().next().is_some() {
            Ci::Failing
        } else if self.checks.iter().any(|c| c.bucket == "pending") {
            Ci::Pending
        } else if self.checks.is_empty() {
            Ci::None
        } else {
            Ci::Passing
        }
    }

    /// What can be sent to the agent: one key per failing check run and per comment.
    pub fn feedback_keys(&self) -> Vec<String> {
        let checks = self.failing().map(|c| format!("check:{}:{}", c.name, c.link));
        checks.chain(self.comments.iter().map(|c| format!("comment:{}", c.id))).collect()
    }

    /// A short message for the agent about the failing checks and the comments whose keys are not in `skip`;
    /// `None` when there is nothing.
    pub fn feedback(&self, branch: &str, skip: &BTreeSet<String>) -> Option<String> {
        let failing: Vec<&Check> = self.failing().filter(|c| !skip.contains(&format!("check:{}:{}", c.name, c.link))).collect();
        let comments: Vec<&Comment> = self.comments.iter().filter(|c| !skip.contains(&format!("comment:{}", c.id))).collect();
        if failing.is_empty() && comments.is_empty() {
            return None;
        }
        let mut text = format!("Pull request #{} ({}) needs attention.", self.number, self.url);
        if !failing.is_empty() {
            text.push_str("\nFailing checks (the link shows the log):");
            for c in failing {
                text.push_str(&format!("\n- {}: {}", c.name, c.link));
            }
        }
        if !comments.is_empty() {
            text.push_str("\nReview comments:");
            for c in comments.iter().rev().take(10).rev() {
                let place = match (&c.path, c.line) {
                    (Some(p), Some(l)) => format!("{p}:{l} "),
                    (Some(p), None) => format!("{p} "),
                    _ => String::new(),
                };
                let body: String = c.body.split_whitespace().collect::<Vec<_>>().join(" ");
                let body = if body.chars().count() > 400 { format!("{}…", body.chars().take(400).collect::<String>()) } else { body };
                text.push_str(&format!("\n- {place}({}): {body}", c.author));
            }
        }
        text.push_str(&format!("\nFix these on {branch}, commit and push."));
        Some(text)
    }
}

/// The open (or last) pull request of the branch with its checks and comments; `Ok(None)` when it has none.
pub fn pull_request(cwd: &Path) -> Res<Option<Pr>> {
    pull_request_with(&gh_program(), cwd)
}

/// A pull request's state in one word, for a Lead watching CI: `merged`, `closed`, or for an open one its checks'
/// `passing`, `failing`, `pending` or `no checks`. `pr` is its URL, number or branch; `repo` any folder of the repository.
pub fn pr_state(repo: &Path, pr: &str) -> Res<String> {
    let gh = gh_program();
    let view = run(&gh, repo, &["pr", "view", pr, "--json", "state,statusCheckRollup"], QUICK)?;
    if !view.ok {
        return Err(format!("gh pr view: {}", view.stderr.trim()));
    }
    let v: serde_json::Value = serde_json::from_str(&view.stdout).map_err(|e| format!("gh pr view gave no JSON: {e}"))?;
    Ok(pr_state_of(&v))
}

fn pr_state_of(v: &serde_json::Value) -> String {
    match v["state"].as_str().unwrap_or_default() {
        "MERGED" => return "merged".into(),
        "CLOSED" => return "closed".into(),
        _ => {}
    }
    let checks = v["statusCheckRollup"].as_array().cloned().unwrap_or_default();
    let word = |c: &serde_json::Value, k: &str| c[k].as_str().unwrap_or_default().to_uppercase();
    let failed = |c: &serde_json::Value| {
        matches!(word(c, "conclusion").as_str(), "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE")
            || matches!(word(c, "state").as_str(), "FAILURE" | "ERROR")
    };
    let pending = |c: &serde_json::Value| {
        let status = word(c, "status");
        (!status.is_empty() && status != "COMPLETED") || word(c, "state") == "PENDING"
    };
    if checks.is_empty() {
        "no checks".into()
    } else if checks.iter().any(failed) {
        "failing".into()
    } else if checks.iter().any(pending) {
        "pending".into()
    } else {
        "passing".into()
    }
}

fn pull_request_with(gh: &str, cwd: &Path) -> Res<Option<Pr>> {
    let t = target(cwd)?;
    let view = run(gh, t.host_dir(), &["pr", "view", &t.branch, "--json", "number,url,state,reviews,comments"], QUICK)?;
    if !view.ok {
        if view.stderr.contains("no pull requests found") {
            return Ok(None);
        }
        return Err(format!("gh pr view: {}", view.stderr));
    }
    let v: serde_json::Value = serde_json::from_str(&view.stdout).map_err(|e| format!("gh pr view gave no JSON: {e}"))?;
    let number = v["number"].as_u64().ok_or("gh pr view gave no number")?;
    let author = |c: &serde_json::Value| c["author"]["login"].as_str().or(c["user"]["login"].as_str()).unwrap_or("someone").to_string();
    let text = |c: &serde_json::Value, key: &str| c[key].as_str().unwrap_or_default().to_string();
    let id = |c: &serde_json::Value| match &c["id"] {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let mut comments: Vec<Comment> = Vec::new();
    for c in v["reviews"].as_array().into_iter().flatten().chain(v["comments"].as_array().into_iter().flatten()) {
        if !text(c, "body").trim().is_empty() {
            comments.push(Comment { id: id(c), author: author(c), path: None, line: None, body: text(c, "body") });
        }
    }
    // Line comments of reviews are only in the REST API.
    let inline = run(gh, t.host_dir(), &["api", &format!("repos/{{owner}}/{{repo}}/pulls/{number}/comments")], QUICK)?;
    if inline.ok
        && let Ok(serde_json::Value::Array(list)) = serde_json::from_str(&inline.stdout)
    {
        for c in &list {
            let line = c["line"].as_u64().or(c["original_line"].as_u64());
            comments.push(Comment { id: id(c), author: author(c), path: c["path"].as_str().map(str::to_string), line, body: text(c, "body") });
        }
    }
    // Pending or failing checks make gh exit non-zero; its JSON is still the answer. None at all is an error text.
    let checks = run(gh, t.host_dir(), &["pr", "checks", &number.to_string(), "--json", "name,bucket,link"], QUICK)?;
    let checks: Vec<Check> = serde_json::from_str(&checks.stdout).unwrap_or_default();
    Ok(Some(Pr { number, url: text(&v, "url"), state: text(&v, "state"), checks, comments }))
}

// ---- Sending feedback to the agent --------------------------------------------------------------------------------

fn sent_path(home: &Path) -> PathBuf {
    home.join("pr-feedback.json")
}

/// The feedback keys already sent to each conversation (so automatic sending says each thing once).
pub fn sent(home: &Path) -> BTreeMap<String, BTreeSet<String>> {
    std::fs::read(sent_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Queues the pull request's feedback to conversation `name` (only what was not sent before when `only_new`), and
/// records it as sent. `Ok(false)` when there was nothing to send.
pub fn send_feedback(home: &Path, name: &str, branch: &str, pr: &Pr, only_new: bool) -> Res<bool> {
    let mut all = sent(home);
    let before = all.get(name).cloned().unwrap_or_default();
    let skip = if only_new { before.clone() } else { BTreeSet::new() };
    let Some(text) = pr.feedback(branch, &skip) else { return Ok(false) };
    let record = agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
    if !matches!(record.kind, agent::Kind::Claude | agent::Kind::Codex) {
        return Err("Only Claude and Codex conversations take queued messages; copy the feedback from bca git feedback instead.".into());
    }
    let id = format!("pr-{}-{}", pr.number, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    crate::inbox::enqueue(home, &record, &id, &text, None, None)?;
    all.insert(name.to_string(), before.into_iter().chain(pr.feedback_keys()).collect());
    let json = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&sent_path(home), &json)?;
    Ok(true)
}

// ---- bca git -------------------------------------------------------------------------------------------------------

pub const USAGE: &str = "bca git — an agent's own branch: status, commit, rebase, push, pull request, merge, discard

usage: bca git <action> <conversation> [options]
  status <c> [--json]            branch, base, commits ahead/behind, pull request and CI
  message <c>                    the drafted commit message: the task's goal and what changed
  commit <c> [-m <message>]      commit every change in its worktree (the drafted message without -m)
  rebase <c>                     rebase its branch on its base; a conflict stops it and changes nothing
  push <c>                       git push -u origin <branch>
  pr <c>                         push and open a pull request with gh (title and body from the task note and commits)
  merge <c> [--check <cmd>]...   merge into its base, running the checks (and every git config bca.check),
                                 then remove the worktree; the branch is kept
  discard <c> [--delete-branch] [--force]
                                 remove its worktree; --force drops uncommitted changes, --delete-branch the branch
  feedback <c> [--send] [--new]  its pull request's failing checks and review comments; --send queues them to the
                                 conversation, --new only what was not sent before
<c> is a conversation name, or the folder of an agent's worktree. Pull requests and CI need gh, signed in.";

/// The folder of conversation `who`, or `who` itself when it is a folder.
pub(crate) fn folder_of(who: &str) -> Res<(Option<String>, PathBuf)> {
    if agent::is_safe_name(who)
        && let Some(record) = agent::load(who)?
    {
        return Ok((Some(record.name), PathBuf::from(record.cwd)));
    }
    let path = PathBuf::from(who);
    if path.is_dir() {
        return Ok((None, path));
    }
    Err(format!("No conversation or folder {who:?}"))
}

pub fn run_cli(args: &[String]) -> Res<()> {
    let (Some(action), Some(who)) = (args.first(), args.get(1)) else {
        println!("{USAGE}");
        return Ok(());
    };
    if matches!(action.as_str(), "help" | "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    let rest = &args[2..];
    let flag = |f: &str| rest.iter().any(|a| a == f);
    let values = |f: &str| rest.windows(2).filter(|w| w[0] == f).map(|w| w[1].clone()).collect::<Vec<_>>();
    if let Some(unknown) = rest.iter().enumerate().find(|(i, a)| {
        a.starts_with('-') && !matches!(a.as_str(), "--json" | "--send" | "--new" | "--delete-branch" | "--force" | "-m" | "--check")
            && !(*i > 0 && matches!(rest[i - 1].as_str(), "-m" | "--check"))
    }) {
        return Err(format!("bca git {action} does not take {}", unknown.1));
    }
    let (name, cwd) = folder_of(who)?;
    let said = match action.as_str() {
        "status" => {
            let info = info(&cwd);
            let gh = gh_program();
            let pr = match info.as_ref().filter(|i| i.own) {
                Some(_) => gh_ready(&gh).and_then(|()| pull_request_with(&gh, &cwd)),
                None => Ok(None),
            };
            if flag("--json") {
                let json = serde_json::json!({ "branch": info, "pull_request": pr.as_ref().ok(), "pull_request_error": pr.as_ref().err() });
                println!("{}", serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?);
                return Ok(());
            }
            let Some(i) = info else { return Err(format!("{} is not on a Git branch.", cwd.display())) };
            let mut text = format!("Branch: {}", i.branch);
            if let Some(base) = &i.base {
                text.push_str(&format!("\n{} ahead of {base}, {} behind", i.ahead, i.behind));
            }
            text.push_str(if i.own { "\nIts own worktree: the branch actions apply." } else { "\nNot an agent's own worktree." });
            match pr {
                Ok(Some(pr)) => {
                    text.push_str(&format!("\nPull request #{} ({}) {}, CI {:?}", pr.number, pr.url, pr.state, pr.ci()));
                    for c in &pr.checks {
                        text.push_str(&format!("\n  {}\t{}\t{}", c.bucket, c.name, c.link));
                    }
                }
                Ok(None) if i.own => text.push_str("\nNo pull request."),
                Ok(None) => {}
                Err(e) => text.push_str(&format!("\nPull request unknown: {e}")),
            }
            text
        }
        "message" => draft_message(&cwd)?,
        "commit" => {
            let message = match values("-m").pop() {
                Some(m) => m,
                None => draft_message(&cwd)?,
            };
            commit(&cwd, &message)?
        }
        "rebase" => rebase(&cwd)?,
        "push" => push(&cwd)?,
        "pr" => open_pr(&cwd)?,
        "merge" => {
            // A Lead (or its worker) merging into the main branch needs the user's approval, which counts once.
            let home = crate::agent::bca_home();
            let caller = std::env::var("BCA_ID").ok().filter(|n| !n.is_empty());
            let gate = match info(&cwd).and_then(|i| i.base) {
                Some(base) => {
                    let root = PathBuf::from(value(&cwd, &["rev-parse", "--show-toplevel"])?);
                    crate::lead::driver::merge_gate(&home, caller.as_deref(), &root, &base)?
                }
                None => None,
            };
            let said = merge(&cwd, &values("--check"))?;
            if let Some((lead, approval)) = gate {
                crate::lead::driver::used(&crate::app_session::cli_config(), &lead, &approval)?;
            }
            said
        }
        "discard" => discard(&cwd, flag("--delete-branch"), flag("--force"))?,
        "feedback" => {
            let gh = gh_program();
            gh_ready(&gh)?;
            let pr = pull_request_with(&gh, &cwd)?.ok_or("This branch has no pull request.")?;
            let branch = info(&cwd).map(|i| i.branch).unwrap_or_default();
            if flag("--send") {
                let name = name.ok_or("--send needs a conversation name, not a folder")?;
                if send_feedback(&agent::bca_home(), &name, &branch, &pr, flag("--new"))? { format!("Queued the feedback to {name}.") } else { "Nothing to send.".into() }
            } else {
                let skip = match (&name, flag("--new")) {
                    (Some(n), true) => sent(&agent::bca_home()).remove(n).unwrap_or_default(),
                    _ => BTreeSet::new(),
                };
                pr.feedback(&branch, &skip).unwrap_or_else(|| "No failing checks or review comments.".into())
            }
        }
        other => return Err(format!("Unknown action {other:?}. Run bca git help for usage.")),
    };
    println!("{said}");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pull_requests_state_in_one_word() {
        let v = |j: &str| pr_state_of(&serde_json::from_str(j).unwrap());
        assert_eq!(v(r#"{"state":"MERGED","statusCheckRollup":[]}"#), "merged");
        assert_eq!(v(r#"{"state":"OPEN","statusCheckRollup":[]}"#), "no checks");
        assert_eq!(v(r#"{"state":"OPEN","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"IN_PROGRESS","conclusion":""}]}"#), "pending");
        assert_eq!(v(r#"{"state":"OPEN","statusCheckRollup":[{"status":"IN_PROGRESS"},{"status":"COMPLETED","conclusion":"FAILURE"}]}"#), "failing");
        assert_eq!(v(r#"{"state":"OPEN","statusCheckRollup":[{"state":"SUCCESS"},{"status":"COMPLETED","conclusion":"SKIPPED"}]}"#), "passing");
    }

    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-branch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::platform::canonicalize(&dir).unwrap()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// `<root>/proj` on `main` with one commit and a bare `origin`.
    fn repo(root: &Path) -> PathBuf {
        let (origin, proj) = (root.join("origin.git"), root.join("proj"));
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "--bare", "-b", "main"]);
        std::fs::create_dir_all(proj.join("sub")).unwrap();
        git(&proj, &["init", "-q", "-b", "main"]);
        git(&proj, &["config", "user.name", "t"]);
        git(&proj, &["config", "user.email", "t@t"]);
        git(&proj, &["config", "commit.gpgsign", "false"]);
        std::fs::write(proj.join("a.txt"), "one\n").unwrap();
        std::fs::write(proj.join("sub/b.txt"), "two\n").unwrap();
        git(&proj, &["add", "."]);
        git(&proj, &["commit", "-qm", "start"]);
        git(&proj, &["remote", "add", "origin", origin.to_str().unwrap()]);
        proj
    }

    #[test]
    fn slugs_are_branch_and_folder_safe() {
        assert_eq!(slug("Fix the Search jump!"), "fix-the-search-jump");
        assert_eq!(slug("  Task 3 "), "task-3");
        assert_eq!(slug("ü"), "");
        assert_eq!(slug(&"x".repeat(60)).len(), 40);
    }

    #[test]
    fn a_folder_outside_git_is_used_as_it_is() {
        let root = temp("plain");
        assert_eq!(place(&root, Some("t"), "claude-x").unwrap(), None);
        git(&root, &["init", "-q"]);
        assert_eq!(place(&root, Some("t"), "claude-x").unwrap(), None, "no commit yet");
    }

    #[test]
    fn each_agent_gets_its_own_worktree_and_branch() {
        let root = temp("place");
        let proj = repo(&root);
        let first = place(&proj, Some("Fix search"), "claude-proj").unwrap().unwrap();
        assert_eq!(first.root, root.join("proj-wt/fix-search-claude-proj"));
        assert_eq!(first.branch, "bca/fix-search/claude-proj");
        assert_eq!(git(&first.root, &["branch", "--show-current"]), first.branch);
        let note = workspace::load_task(&first.root).unwrap().unwrap();
        assert_eq!((note.goal.as_str(), note.base_branch.as_str(), note.scope.clone()), ("Fix search", "main", vec![".".to_string()]));
        let again = place(&proj, Some("Fix search"), "claude-proj").unwrap().unwrap();
        assert_eq!(again.branch, "bca/fix-search/claude-proj-2", "a taken name gets a number");
        let sub = place(&proj.join("sub"), None, "codex-sub").unwrap().unwrap();
        assert_eq!(sub.cwd, root.join("proj-wt/codex-sub/sub"), "a subfolder project starts in the same subfolder");
        assert_eq!(sub.branch, "bca/codex-sub");
        unplace(&again);
        assert!(!again.root.exists());
        assert!(git(&proj, &["branch", "--list", &again.branch]).is_empty());
    }

    #[test]
    fn commit_rebase_push_merge_and_discard() {
        let root = temp("flow");
        let proj = repo(&root);
        let wt = place(&proj, Some("Add c"), "claude-proj").unwrap().unwrap();
        let i = info(&wt.cwd).unwrap();
        assert_eq!((i.own, i.ahead, i.behind, i.base.as_deref(), i.pushed), (true, 0, 0, Some("main"), false));
        assert!(info(&proj).is_some_and(|i| !i.own), "the main checkout is not an own worktree");
        assert!(commit(&proj, "x").unwrap_err().contains("not an agent's own worktree"));

        std::fs::write(wt.cwd.join("c.txt"), "three\n").unwrap();
        let draft = draft_message(&wt.cwd).unwrap();
        assert!(draft.starts_with("Add c\n") && draft.contains("New: c.txt"), "{draft}");
        assert!(merge(&wt.cwd, &[]).unwrap_err().contains("uncommitted"));
        commit(&wt.cwd, "Add c").unwrap();
        assert!(commit(&wt.cwd, "again").unwrap_err().contains("Nothing to commit"));
        // The base moves on: one behind, then a rebase catches up.
        std::fs::write(proj.join("a.txt"), "one more\n").unwrap();
        git(&proj, &["commit", "-qam", "main moves"]);
        assert_eq!(info(&wt.cwd).map(|i| (i.ahead, i.behind)), Some((1, 1)));
        rebase(&wt.cwd).unwrap();
        assert_eq!(info(&wt.cwd).map(|i| (i.ahead, i.behind)), Some((1, 0)));

        push(&wt.cwd).unwrap();
        assert_eq!(git(&root.join("origin.git"), &["branch", "--list", &wt.branch]).trim_start_matches("* "), wt.branch);
        assert!(info(&wt.cwd).unwrap().pushed);

        let failing = merge(&wt.cwd, &["exit 3".into()]).unwrap_err();
        assert!(failing.contains("check failed"), "{failing}");
        assert!(wt.root.exists(), "a failed merge keeps the worktree");
        let said = merge(&wt.cwd, &["true".into()]).unwrap();
        assert!(said.starts_with("Merged bca/add-c/claude-proj into main"), "{said}");
        assert!(proj.join("c.txt").exists(), "main has the work");
        assert!(!wt.root.exists(), "the worktree is gone");
        assert!(!git(&proj, &["branch", "--list", &wt.branch]).is_empty(), "the branch is kept");

        let other = place(&proj, Some("Drop"), "codex-proj").unwrap().unwrap();
        std::fs::write(other.cwd.join("d.txt"), "draft\n").unwrap();
        assert!(discard(&other.cwd, false, false).unwrap_err().contains("uncommitted"));
        discard(&other.cwd, true, true).unwrap();
        assert!(!other.root.exists());
        assert!(git(&proj, &["branch", "--list", &other.branch]).is_empty(), "deleted on request");
    }

    #[test]
    fn a_rebase_conflict_changes_nothing() {
        let root = temp("conflict");
        let proj = repo(&root);
        let wt = place(&proj, Some("Edit a"), "claude-proj").unwrap().unwrap();
        std::fs::write(wt.cwd.join("a.txt"), "mine\n").unwrap();
        commit(&wt.cwd, "mine").unwrap();
        let before = git(&wt.cwd, &["rev-parse", "HEAD"]);
        std::fs::write(proj.join("a.txt"), "theirs\n").unwrap();
        git(&proj, &["commit", "-qam", "theirs"]);
        let e = rebase(&wt.cwd).unwrap_err();
        assert!(e.contains("conflicts in a.txt"), "{e}");
        assert_eq!(git(&wt.cwd, &["rev-parse", "HEAD"]), before);
        assert!(git(&wt.cwd, &["status", "--porcelain"]).is_empty());
    }

    /// A stand-in `gh`: answers from files in `dir` and logs its arguments.
    fn fake_gh(dir: &Path, signed_in: bool) -> String {
        let script = dir.join("gh");
        let body = format!(
            r#"#!/bin/sh
echo "$@" >> '{log}'
case "$1 $2" in
  "--version ") echo "gh version 2.60.0" ;;
  "auth status") exit {auth} ;;
  "pr view") if [ -f '{dir}/view.json' ]; then cat '{dir}/view.json'; else echo "no pull requests found for branch" >&2; exit 1; fi ;;
  "pr create") touch '{dir}/view.json'; echo "https://github.com/o/r/pull/7" ;;
  "pr checks") cat '{dir}/checks.json'; exit 8 ;;
  "api repos/{{owner}}/{{repo}}/pulls/7/comments") cat '{dir}/inline.json' ;;
  *) exit 1 ;;
esac
"#,
            log = dir.join("gh.log").display(),
            dir = dir.display(),
            auth = if signed_in { 0 } else { 1 },
        );
        std::fs::write(&script, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script.to_string_lossy().into_owned()
    }

    #[test]
    #[cfg(unix)]
    fn without_gh_the_reason_is_plain() {
        let root = temp("nogh");
        assert!(gh_ready(&root.join("missing-gh").to_string_lossy()).unwrap_err().contains("not installed"));
        assert!(gh_ready(&fake_gh(&root, false)).unwrap_err().contains("gh auth login"));
    }

    #[test]
    #[cfg(unix)]
    fn a_pull_request_is_opened_and_its_feedback_read() {
        let root = temp("pr");
        let proj = repo(&root);
        let fake = root.join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        let gh = fake_gh(&fake, true);
        let wt = place(&proj, Some("Add c"), "claude-proj").unwrap().unwrap();
        assert!(open_pr_with(&gh, &wt.cwd).unwrap_err().contains("no commits"));
        std::fs::write(wt.cwd.join("c.txt"), "three\n").unwrap();
        commit(&wt.cwd, "Add c").unwrap();
        assert_eq!(pull_request_with(&gh, &wt.cwd).unwrap(), None);
        assert_eq!(open_pr_with(&gh, &wt.cwd).unwrap(), "https://github.com/o/r/pull/7");
        let log = std::fs::read_to_string(fake.join("gh.log")).unwrap();
        assert!(log.contains("pr create --base main --head bca/add-c/claude-proj --title Add c --body Add c"), "{log}");
        assert!(info(&wt.cwd).unwrap().pushed, "pushed before the pull request");

        std::fs::write(fake.join("view.json"), r#"{"number":7,"url":"https://github.com/o/r/pull/7","state":"OPEN",
            "reviews":[{"id":"R1","author":{"login":"ann"},"body":"Please   add a test.","state":"CHANGES_REQUESTED"},{"id":"R2","author":{"login":"bob"},"body":""}],
            "comments":[]}"#).unwrap();
        std::fs::write(fake.join("checks.json"), r#"[{"name":"build","bucket":"fail","link":"https://ci/1"},{"name":"lint","bucket":"pending","link":"https://ci/2"}]"#).unwrap();
        std::fs::write(fake.join("inline.json"), r#"[{"id":99,"path":"c.txt","line":1,"body":"Typo","user":{"login":"cy"}}]"#).unwrap();
        let pr = pull_request_with(&gh, &wt.cwd).unwrap().unwrap();
        assert_eq!((pr.number, pr.ci()), (7, Ci::Failing));
        assert_eq!(pr.comments.len(), 2, "empty review bodies are left out");
        let text = pr.feedback("bca/add-c/claude-proj", &BTreeSet::new()).unwrap();
        assert!(text.contains("- build: https://ci/1"), "{text}");
        assert!(text.contains("- (ann): Please add a test."), "{text}");
        assert!(text.contains("- c.txt:1 (cy): Typo"), "{text}");
        assert!(!text.contains("lint"), "pending is not failing");
        let all: BTreeSet<String> = pr.feedback_keys().into_iter().collect();
        assert_eq!(pr.feedback("b", &all), None, "everything was sent");
        assert_eq!(open_pr_with(&gh, &wt.cwd).unwrap(), "https://github.com/o/r/pull/7", "an open one is reused");
    }

    #[test]
    #[cfg(unix)]
    fn a_worktree_can_start_on_another_branch_and_a_bare_branch_gets_a_pull_request() {
        let root = temp("place-on");
        let proj = repo(&root);
        git(&proj, &["branch", "bca/goal/x"]);
        assert!(place_on(&proj, Some("missing"), Some("x"), "a").unwrap_err().contains("no branch missing"));
        let wt = place_on(&proj, Some("bca/goal/x"), Some("x"), "api").unwrap().unwrap();
        assert_eq!(wt.branch, "bca/x/api");
        assert_eq!(info(&wt.cwd).unwrap().base.as_deref(), Some("bca/goal/x"), "rebase and merge go back to the run branch");
        std::fs::write(wt.cwd.join("c.txt"), "three\n").unwrap();
        commit(&wt.cwd, "Add c").unwrap();
        merge(&wt.cwd, &[]).unwrap();
        assert_eq!(git(&proj, &["show", "bca/goal/x:c.txt"]), "three");
        let fake = root.join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        let gh = fake_gh(&fake, true);
        assert_eq!(open_pr_for_with(&gh, &proj, "bca/goal/x", "main", "Goal x", "body").unwrap(), "https://github.com/o/r/pull/7");
        assert_eq!(git(&root.join("origin.git"), &["show", "bca/goal/x:c.txt"]), "three", "pushed to origin, never checked out");
        let log = std::fs::read_to_string(fake.join("gh.log")).unwrap();
        assert!(log.contains("pr create --base main --head bca/goal/x --title Goal x --body body"), "{log}");
    }

    #[test]
    fn checkpoints_work_in_an_own_worktree() {
        let root = temp("checkpoint");
        let proj = repo(&root);
        let wt = place(&proj, Some("Keep"), "claude-proj").unwrap().unwrap();
        std::fs::write(wt.cwd.join("c.txt"), "wip\n").unwrap();
        let record: agent::Agent = serde_json::from_value(serde_json::json!({
            "name": "claude-proj", "kind": "claude", "command": "claude", "cwd": wt.cwd.display().to_string(),
            "created_at": 1, "status": "idle", "status_since": 1,
        }))
        .unwrap();
        let meta = crate::checkpoint::save(&root.join("home"), &root.join("user"), &record).unwrap();
        assert_eq!(meta.branch.as_deref(), Some("bca/keep/claude-proj"));
        assert_eq!(meta.cwd, wt.root.display().to_string());
        assert!(git(&wt.cwd, &["status", "--porcelain"]).contains("c.txt"), "the worktree is untouched");
    }
}
