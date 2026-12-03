//! A conversation's branch in the sidebar: a line under its title (commits ahead of and behind its base, the branch,
//! its pull request), a dot for the pull request's CI, and the context menu of branch actions
//! (`bca_app_core::gitflow`). Branches are read in the background, never while drawing.

use super::Workspace;
use crate::model::{self, Conversation};
use bca::branch::{Ci, Pr};
use bca_app_core::gitflow::{Action, AgentGit};
use gpui::{AnyElement, Context, Hsla, IntoElement, ParentElement, PromptLevel, Styled, WeakEntity, Window, div, prelude::*, px, rgb};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};
use std::collections::BTreeSet;
use std::time::Duration;

/// How often branches are read; pull requests and CI every `PR_EVERY` reads (two minutes).
const EVERY: Duration = Duration::from_secs(15);
const PR_EVERY: u32 = 8;

/// `↑ahead ↓behind  branch · #PR`, the `bca/` prefix left out.
fn branch_text(git: &AgentGit) -> String {
    let i = &git.info;
    let mut text = String::new();
    if i.base.is_some() {
        text.push_str(&format!("↑{} ↓{}  ", i.ahead, i.behind));
    }
    text.push_str(i.branch.strip_prefix("bca/").unwrap_or(&i.branch));
    if let Some(pr) = &git.pr {
        text.push_str(&format!(" · #{}", pr.number));
    }
    text
}

fn ci_color(pr: &Pr) -> Option<Hsla> {
    match pr.ci() {
        Ci::Failing => Some(rgb(0xff3b30).into()),
        Ci::Pending => Some(rgb(0xffcc00).into()),
        Ci::Passing => Some(rgb(0x34c759).into()),
        Ci::None => None,
    }
}

/// A short reason the pull request items are greyed out.
fn gh_short(problem: &str) -> &'static str {
    if problem.contains("not installed") { "needs gh" } else { "gh not signed in" }
}

impl Workspace {
    /// Reads every conversation's branch now and then on the background executor, for the sidebar and the
    /// automatic feedback.
    pub(super) fn watch_branches(core: std::sync::Arc<bca_app_core::AppCore>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut round: u32 = 0;
            loop {
                let (core, prs) = (core.clone(), round.is_multiple_of(PR_EVERY));
                let snapshot = cx.background_executor().spawn(async move { core.git_refresh(prs) }).await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |ws, cx| {
                    if ws.git != snapshot {
                        ws.git = snapshot;
                        cx.notify();
                    }
                });
                round = round.wrapping_add(1);
                cx.background_executor().timer(EVERY).await;
            }
        })
        .detach();
    }

    /// The line under a conversation's title (its branch, and what its last turn changed), and its CI dot.
    pub(super) fn branch_line(&self, agent: &str, active: bool, cx: &Context<Self>) -> (Option<AnyElement>, Option<AnyElement>) {
        let Some(git) = self.git.agents.get(agent) else { return (None, None) };
        let muted = if active { super::selected_fg(cx.theme()).opacity(0.8) } else { cx.theme().muted_foreground };
        let line = h_flex()
            .gap(px(6.))
            .text_size(px(10.5))
            .text_color(muted)
            .child(div().min_w_0().truncate().child(branch_text(git)))
            .children(git.last_turn.map(|stat| div().flex_none().child(stat.summary())))
            .into_any_element();
        let dot = git.pr.as_ref().and_then(ci_color).map(|c| div().size(px(6.)).rounded_full().bg(c).into_any_element());
        (Some(line), dot)
    }

    /// Runs `action` on `agent`'s branch off the UI thread; the result shows above the tabs. A new pull request
    /// opens in the browser.
    fn run_git(&mut self, agent: String, action: Action, doing: &str, cx: &mut Context<Self>) {
        self.notice = Some(format!("{doing}…").into());
        self.error = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let (result, snapshot) = cx
                .background_executor()
                .spawn(async move {
                    let result = core.git_act(&agent, &action);
                    if let (Action::OpenPr, Ok(url)) = (&action, &result) {
                        let _ = core.path_open(url);
                    }
                    (result, core.git_refresh(false))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |ws, cx| {
                ws.git = snapshot;
                match result {
                    Ok(said) => ws.notice = Some(said.into()),
                    Err(e) => {
                        ws.notice = None;
                        ws.error = Some(e.into());
                    }
                }
                ws.sections = model::build(&ws.core);
                cx.notify();
            });
        })
        .detach();
    }

    /// The commit dialog, its message drafted from the task's goal and the changed files.
    fn commit_dialog(&mut self, agent: String, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.core.clone();
        let name = agent.clone();
        cx.spawn_in(window, async move |this, cx| {
            let draft = cx.background_executor().spawn(async move { core.git_draft(&name) }).await;
            let _ = this.update_in(cx, |ws, window, cx| match draft {
                Ok(text) => ws.open_commit_dialog(agent, text, window, cx),
                Err(e) => {
                    ws.error = Some(e.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_commit_dialog(&mut self, agent: String, draft: String, window: &mut Window, cx: &mut Context<Self>) {
        let message = cx.new(|cx| TextareaState::new(window, cx).rows(8).default_value(draft));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (message, this, agent) = (message.clone(), this.clone(), agent.clone());
            dialog
                .title("Commit")
                .child(
                    v_flex()
                        .gap(px(10.))
                        .child(div().text_size(px(12.)).child("Commits every change in the worktree, new files too."))
                        .child(Textarea::new(&message)),
                )
                .button_props(DialogButtonProps::default().ok_text("Commit").show_cancel(true))
                .on_ok(move |_, _, cx| {
                    let text = message.read(cx).value().to_string();
                    let _ = this.update(cx, |ws, cx| ws.run_git(agent.clone(), Action::Commit(text), "Committing", cx));
                    true
                })
        });
    }

    /// Asks before an action that removes the worktree. `choices` are the buttons besides Cancel, each with its action.
    fn confirm_git(&mut self, agent: String, title: String, detail: String, choices: Vec<(&'static str, Action)>, window: &mut Window, cx: &mut Context<Self>) {
        let mut buttons: Vec<&str> = choices.iter().map(|(label, _)| *label).collect();
        buttons.push("Cancel");
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &buttons, cx);
        cx.spawn(async move |this, cx| {
            let Ok(picked) = answer.await else { return };
            let Some((label, action)) = choices.into_iter().nth(picked) else { return };
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |ws, cx| ws.run_git(agent, action, label, cx));
        })
        .detach();
    }

    fn set_auto_feedback(&mut self, task: &str, on: bool, cx: &mut Context<Self>) {
        if let Err(e) = self.core.task_set_auto_feedback(task, on) {
            self.error = Some(e.into());
        }
        self.refresh(cx);
    }
}

/// The context menu of a conversation: Show Changes, then its branch actions when it works in a worktree of its own.
pub(super) fn menu(menu: PopupMenu, this: WeakEntity<Workspace>, conv: &Conversation, git: Option<&AgentGit>, gh_problem: Option<&str>) -> PopupMenu {
    let show = {
        let (this, agent) = (this.clone(), conv.agent.clone());
        PopupMenuItem::new("Show Changes").on_click(move |_, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.show_changes(&agent, true, window, cx));
        })
    };
    let menu = menu.item(show).item(PopupMenuItem::separator());
    let Some(g) = git else {
        return menu.item(PopupMenuItem::label("Not in a Git repository"));
    };
    if !g.info.own {
        return menu
            .item(PopupMenuItem::label(format!("On {}", g.info.branch)))
            .item(PopupMenuItem::label("Not a worktree of its own: start a task with Own worktree on"));
    }
    let base = g.info.base.clone().unwrap_or_default();
    let agent = conv.agent.clone();
    let act = |label: String, action: Action, doing: &'static str| {
        let (this, agent) = (this.clone(), agent.clone());
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = this.update(cx, |ws, cx| ws.run_git(agent.clone(), action.clone(), doing, cx));
        })
    };
    let commit = {
        let (this, agent) = (this.clone(), agent.clone());
        PopupMenuItem::new("Commit…").on_click(move |_, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.commit_dialog(agent.clone(), window, cx));
        })
    };
    let pr = match (&g.pr, gh_problem) {
        (Some(pr), _) => {
            let url = pr.url.clone();
            PopupMenuItem::new(format!("View Pull Request #{}", pr.number)).on_click(move |_, _, _| {
                let _ = bca_app_core::files::open(&url);
            })
        }
        (None, Some(problem)) => PopupMenuItem::new(format!("Open Pull Request ({})", gh_short(problem))).disabled(true),
        (None, None) => act("Open Pull Request".into(), Action::OpenPr, "Opening a pull request"),
    };
    let merge = {
        let (this, agent, branch, base) = (this.clone(), agent.clone(), g.info.branch.clone(), base.clone());
        PopupMenuItem::new(format!("Merge into {base}…")).on_click(move |_, window, cx| {
            let detail = format!(
                "{branch} is merged into {base} (the checks in git config bca.check run first). Then its worktree is removed and the conversation ends; the branch is kept."
            );
            let _ = this.update(cx, |ws, cx| {
                ws.confirm_git(agent.clone(), format!("Merge into {base}?"), detail, vec![("Merge", Action::Merge)], window, cx)
            });
        })
    };
    let discard = {
        let (this, agent, branch) = (this.clone(), agent.clone(), g.info.branch.clone());
        PopupMenuItem::new("Discard Worktree…").on_click(move |_, window, cx| {
            let detail = format!("The worktree and its uncommitted changes are removed and the conversation ends. {branch} is kept unless you delete it too.");
            let choices = vec![("Discard", Action::Discard { delete_branch: false }), ("Discard and Delete Branch", Action::Discard { delete_branch: true })];
            let _ = this.update(cx, |ws, cx| ws.confirm_git(agent.clone(), "Discard this worktree?".into(), detail, choices, window, cx));
        })
    };
    let feedback = g.pr.as_ref().and_then(|pr| pr.feedback(&g.info.branch, &BTreeSet::new())).is_some();
    let send = act("Send CI and Review Feedback to Agent".into(), Action::SendFeedback, "Sending feedback").disabled(!feedback);
    let automatic = {
        let (this, task, on) = (this.clone(), conv.task.clone(), conv.auto_feedback);
        PopupMenuItem::new("Send Feedback Automatically").checked(on).on_click(move |_, _, cx| {
            let _ = this.update(cx, |ws, cx| ws.set_auto_feedback(&task, !on, cx));
        })
    };
    let summary = match &g.info.base {
        Some(base) => format!("{}: {} ahead, {} behind {base}", g.info.branch, g.info.ahead, g.info.behind),
        None => g.info.branch.clone(),
    };
    menu.item(PopupMenuItem::label(summary))
        .item(commit)
        .item(act(format!("Rebase on {base}"), Action::Rebase, "Rebasing"))
        .item(act("Push".into(), Action::Push, "Pushing"))
        .item(pr)
        .item(PopupMenuItem::separator())
        .item(merge)
        .item(discard.danger())
        .item(PopupMenuItem::separator())
        .item(send)
        .item(automatic)
}
