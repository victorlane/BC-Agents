//! A task's details, from a conversation's context menu: its name, project, conversations with their status and
//! branch, and Delete Task (which ends its conversations, optionally removing their own worktrees too).

use super::Workspace;
use crate::model::Conversation;
use bca::status::Status;
use bca_app_core::gitflow::Action;
use gpui::{AnyElement, App, Context, Hsla, IntoElement, ParentElement, PromptLevel, SharedString, Styled, Window, div, px};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};

fn status_text(status: Status) -> &'static str {
    match status {
        Status::Running => "Working",
        Status::NeedsApproval => "Needs approval",
        Status::NeedsReply => "Waiting for you",
        Status::Starting => "Starting",
        Status::Idle => "Idle",
        Status::Exited => "Ended",
    }
}

/// How long ago `secs` (Unix seconds) was, in the largest whole unit.
fn age(secs: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let ago = now.saturating_sub(secs);
    match ago {
        0..60 => "just now".into(),
        60..3_600 => format!("{} min ago", ago / 60),
        3_600..86_400 => format!("{} h ago", ago / 3_600),
        _ => format!("{} days ago", ago / 86_400),
    }
}

/// The dialog's body: the task's fields, then one line per conversation (status dot, title, status and branch).
fn details(fields: &[(&'static str, String)], lines: &[(Hsla, String, String)], cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let mut body = v_flex().gap(px(6.)).text_size(px(13.));
    for (label, value) in fields {
        body = body.child(
            h_flex()
                .gap(px(10.))
                .child(div().w(px(110.)).flex_none().text_color(muted).child(*label))
                .child(div().flex_1().min_w_0().truncate().child(value.clone())),
        );
    }
    body = body.child(div().pt(px(6.)).text_color(muted).child("Conversations"));
    if lines.is_empty() {
        body = body.child(div().text_color(muted).child("No conversations."));
    }
    for (dot, title, state) in lines {
        body = body.child(
            h_flex()
                .gap(px(8.))
                .child(div().size(px(7.)).rounded_full().flex_none().bg(*dot))
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .child(div().text_color(muted).child(state.clone())),
        );
    }
    body.into_any_element()
}

impl Workspace {
    /// The conversations of task `id` shown in the sidebar, each once (a project may be listed in several sections).
    pub(super) fn task_conversations(&self, id: &str) -> Vec<Conversation> {
        let mut seen = std::collections::BTreeSet::new();
        self.sections
            .iter()
            .flat_map(|s| &s.projects)
            .flat_map(|p| &p.conversations)
            .filter(|c| c.task == id && seen.insert(c.agent.clone()))
            .cloned()
            .collect()
    }

    pub(super) fn open_task_details(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = match self.core.tasks_load().map(|f| f.tasks.into_iter().find(|t| t.id == id)) {
            Ok(Some(task)) => task,
            Ok(None) => return,
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
                return;
            }
        };
        let conversations = self.task_conversations(&id);
        let home = bca::platform::home_dir().to_string_lossy().to_string();
        let project = match task.project.strip_prefix(&home) {
            Some(rest) => format!("~{rest}"),
            None => task.project.clone(),
        };
        let fields = [
            ("Project", project),
            ("Created", age(task.created_at)),
            ("Own worktrees", if task.worktree { "Yes" } else { "No" }.to_string()),
        ];
        let lines: Vec<(gpui::Hsla, String, String)> = conversations
            .iter()
            .map(|c| {
                let state = match self.git.agents.get(&c.agent).map(|g| g.info.branch.clone()) {
                    Some(b) => format!("{} · {}", status_text(c.status), b.strip_prefix("bca/").unwrap_or(&b)),
                    None => status_text(c.status).to_string(),
                };
                (Self::status_color(c.status), c.title.clone(), state)
            })
            .collect();
        let title: SharedString = task.name.clone().into();
        let this = cx.entity().downgrade();
        let (fields, lines) = (fields.to_vec(), lines);
        let agents: Vec<String> = conversations.iter().map(|c| c.agent.clone()).collect();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (this, id, title, agents) = (this.clone(), id.clone(), title.clone(), agents.clone());
            dialog
                .title(title.clone())
                .width(px(520.))
                .child(details(&fields, &lines, cx))
                .button_props(DialogButtonProps::default().ok_text("Delete Task…").cancel_text("Close").show_cancel(true))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| ws.confirm_delete_task(id.clone(), title.to_string(), agents.clone(), window, cx));
                    true
                })
        });
    }

    /// Asks, then deletes the task: ends its conversations and, if chosen, removes their own worktrees first.
    pub(super) fn confirm_delete_task(&mut self, id: String, name: String, agents: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let own: Vec<String> = agents.iter().filter(|a| self.git.agents.get(*a).is_some_and(|g| g.info.own)).cloned().collect();
        let count = agents.len();
        let mut detail = format!(
            "Ends its {count} conversation{} and removes the task from the sidebar.",
            if count == 1 { "" } else { "s" }
        );
        let mut buttons = vec!["Delete Task"];
        if !own.is_empty() {
            detail.push_str(" Its worktrees stay on disk unless you remove them too; their branches are kept either way.");
            buttons.insert(0, "Delete Task and Worktrees");
        }
        buttons.push("Cancel");
        let answer = window.prompt(PromptLevel::Warning, &format!("Delete “{name}”?"), Some(&detail), &buttons, cx);
        cx.spawn(async move |this, cx| {
            let Ok(picked) = answer.await else { return };
            let remove_worktrees = match buttons.get(picked) {
                Some(&"Delete Task and Worktrees") => true,
                Some(&"Delete Task") => false,
                _ => return,
            };
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |ws, cx| ws.delete_task(id, if remove_worktrees { own } else { Vec::new() }, cx));
        })
        .detach();
    }

    fn delete_task(&mut self, id: String, worktrees: Vec<String>, cx: &mut Context<Self>) {
        self.notice = Some("Deleting the task…".into());
        self.error = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    for agent in &worktrees {
                        core.git_act(agent, &Action::Discard { delete_branch: false })?;
                    }
                    core.task_delete(&id).map(|_| ())
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |ws, cx| {
                match result {
                    Ok(()) => ws.notice = Some("Task deleted.".into()),
                    Err(e) => {
                        ws.notice = None;
                        ws.error = Some(e.into());
                    }
                }
                ws.refresh(cx);
            });
        })
        .detach();
    }
}
