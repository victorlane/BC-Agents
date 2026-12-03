//! Each conversation's branch, how far it is from its base, and its pull request with CI and reviews, read in the
//! background for the sidebar; and the branch actions of a conversation's context menu (`bca::branch`). A task with
//! automatic feedback on gets new failing checks and review comments queued to its agents as they appear.

use crate::config::Config;
use crate::tasks::{TaskFile, Tasks};
use bca::agent::Res;
use bca::branch::{self, BranchInfo, Pr};
use bca::status::Status;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

/// What is known about one conversation's branch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentGit {
    pub cwd: String,
    pub info: BranchInfo,
    /// Its pull request, as last read (every couple of minutes, only for a pushed own worktree).
    pub pr: Option<Pr>,
    /// What its last turn that changed files changed (`bca::changes`).
    pub last_turn: Option<bca::changes::Stat>,
}

/// The sidebar's view of every conversation's branch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub agents: BTreeMap<String, AgentGit>,
    /// Why pull requests and CI cannot be followed (`gh` missing or signed out); `None` when they can, or before
    /// the first look.
    pub gh_problem: Option<String>,
}

/// A branch action from the context menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Commit(String),
    Rebase,
    Push,
    OpenPr,
    Merge,
    Discard { delete_branch: bool },
    SendFeedback,
}

#[derive(Default)]
pub struct GitWatch {
    last: Mutex<Snapshot>,
}

impl GitWatch {
    /// Reads every conversation's branch (a few quick `git` reads each); with `prs`, also checks `gh` and reads the
    /// pull requests of pushed own worktrees, then sends new feedback for tasks that asked for it. Blocking.
    pub fn refresh(&self, cfg: &Config, tasks: &Tasks, prs: bool) -> Snapshot {
        let file = tasks.load(cfg).unwrap_or_default();
        let (records, _) = bca::agent::list();
        let before = self.last.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut next = Snapshot { gh_problem: before.gh_problem.clone(), ..Snapshot::default() };
        let gh = branch::gh_program();
        if prs {
            next.gh_problem = branch::gh_ready(&gh).err();
        }
        for record in records.iter().filter(|r| file.tasks.iter().any(|t| t.agents.contains(&r.name))) {
            let Some(info) = branch::info(Path::new(&record.cwd)) else { continue };
            let old = before.agents.get(&record.name).and_then(|g| g.pr.clone());
            let pr = if !(info.own && info.pushed) {
                None
            } else if prs && next.gh_problem.is_none() {
                branch::pull_request(Path::new(&record.cwd)).unwrap_or(old)
            } else {
                old
            };
            let last_turn = bca::changes::last_turn(Path::new(&record.cwd), &record.name).map(|t| t.stat);
            next.agents.insert(record.name.clone(), AgentGit { cwd: record.cwd.clone(), info, pr, last_turn });
        }
        if prs {
            send_automatic(cfg, &file, &records, &next);
        }
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
        next
    }

    pub fn last(&self) -> Snapshot {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Runs `action` on conversation `name`'s branch. A merge or discard removes the worktree, so the
    /// conversation, whose folder is gone, is ended too. Returns what was done (a pull request: its URL).
    pub fn act(&self, cfg: &Config, tasks: &Tasks, name: &str, action: &Action) -> Res<String> {
        let record = bca::agent::load(name)?.ok_or_else(|| format!("No conversation {name}"))?;
        let cwd = Path::new(&record.cwd);
        let said = match action {
            Action::Commit(message) => branch::commit(cwd, message)?,
            Action::Rebase => branch::rebase(cwd)?,
            Action::Push => branch::push(cwd)?,
            Action::OpenPr => branch::open_pr(cwd)?,
            Action::Merge => branch::merge(cwd, &[])?,
            Action::Discard { delete_branch } => branch::discard(cwd, *delete_branch, true)?,
            Action::SendFeedback => {
                let pr = match self.last().agents.get(name).and_then(|g| g.pr.clone()) {
                    Some(pr) => pr,
                    None => branch::pull_request(cwd)?.ok_or("This branch has no pull request.")?,
                };
                let info = branch::info(cwd).unwrap_or_default();
                if !branch::send_feedback(&cfg.home, name, &info.branch, &pr, false)? {
                    return Err("The pull request has no failing checks or review comments.".into());
                }
                format!("Sent the pull request's feedback to {name}.")
            }
        };
        // An item started as this task (a task source) moves to done, with a comment, as its source asks.
        let said = match action {
            Action::Merge => {
                let moved = crate::sourcework::merged(cfg, &tasks.load(cfg).unwrap_or_default(), name, &said);
                if moved.is_empty() { said } else { format!("{said} {moved}") }
            }
            _ => said,
        };
        if matches!(action, Action::Merge | Action::Discard { .. })
            && let Err(e) = tasks.kill_agent(cfg, name)
        {
            return Ok(format!("{said} The conversation could not be ended: {e}"));
        }
        Ok(said)
    }
}

/// Queues what is new in each pull request to the agents of tasks with automatic feedback on.
fn send_automatic(cfg: &Config, file: &TaskFile, records: &[bca::agent::Agent], snapshot: &Snapshot) {
    for task in file.tasks.iter().filter(|t| t.auto_feedback) {
        for name in &task.agents {
            let live = records.iter().any(|r| &r.name == name && r.status != Status::Exited);
            let Some(git) = snapshot.agents.get(name).filter(|_| live) else { continue };
            let Some(pr) = git.pr.as_ref().filter(|pr| pr.state == "OPEN") else { continue };
            if let Err(e) = branch::send_feedback(&cfg.home, name, &git.info.branch, pr, true) {
                eprintln!("bca-app: pull request feedback for {name} not sent: {e}");
            }
        }
    }
}
