//! A task's details, from a conversation's context menu: its name, project, whether it is suspended, its
//! conversations with their status and branch, and Suspend Task or Resume Task (`suspend`).

use super::Workspace;
use crate::model::Conversation;
use bca::status::Status;
use gpui::{AnyElement, App, Context, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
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
        let mut fields = vec![
            ("Project", project),
            ("Created", age(task.created_at)),
            ("Runs in", task.sandbox.label().to_string()),
            ("Own worktrees", if task.sandbox == bca::sandbox::Sandbox::Isolated { "A clone each".to_string() } else if task.worktree { "Yes".into() } else { "No".into() }),
            ("State", if task.suspended { "Suspended" } else { "Active" }.to_string()),
        ];
        // Isolated conversations: the image and each one's container (`bca sandbox shell <name>` opens a shell there).
        let placements: Vec<bca::sandbox::Placement> =
            conversations.iter().filter_map(|c| bca::sandbox::load(&self.core.cfg.home, &c.agent)).collect();
        if let Some(first) = placements.first() {
            fields.push(("Image", first.image.clone()));
        }
        for p in &placements {
            fields.push(("Container", format!("{} ({})", p.container(), p.agent)));
        }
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
        // An automatically named task ("Task N") goes by its first conversation's title, as the sidebar shows it.
        let title: SharedString = match conversations.first().filter(|_| task.auto_name) {
            Some(c) => c.title.clone().into(),
            None => task.name.clone().into(),
        };
        let this = cx.entity().downgrade();
        let (fields, lines) = (fields.to_vec(), lines);
        let suspended = task.suspended;
        window.open_dialog(cx, move |dialog, _, cx| {
            let (this, id) = (this.clone(), id.clone());
            dialog
                .title(title.clone())
                .width(px(520.))
                .child(details(&fields, &lines, cx))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(if suspended { "Resume Task" } else { "Suspend Task…" })
                        .cancel_text("Close")
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        if suspended { ws.resume_task(&id, cx) } else { ws.confirm_suspend_task(id.clone(), window, cx) }
                    });
                    true
                })
        });
    }
}
