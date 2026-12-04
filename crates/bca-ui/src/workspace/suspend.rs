//! Suspend Task, Resume Task, Delete Task and Remove Project. Suspending ends a task's conversations but keeps the task, their
//! records, transcripts and worktrees, so opening one later continues it (`AppCore::task_suspend`); its conversations
//! show greyed in the sidebar until it is resumed. Remove Project suspends every task of the folder and takes it off
//! the sidebar; a new task there brings it back.

use super::Workspace;
use crate::model::{Conversation, Project};
use bca::status::Status;
use bca_app_core::AppCore;
use bca_app_core::tasks::TaskFile;
use gpui::{Context, PromptLevel, WeakEntity, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What ending these conversations means, as (status, reopens exactly by its saved session) of each one still
/// running; `working` is how many are mid-turn.
fn effects(running: &[(Status, bool)]) -> String {
    let working = running.iter().filter(|(s, _)| *s == Status::Running).count();
    let fresh = running.iter().filter(|(_, exact)| !exact).count();
    let mut text = String::new();
    if working > 0 {
        let verb = if working == 1 { "is" } else { "are" };
        text.push_str(&format!(" {} {verb} working on a turn right now; that work stops.", count(working, "conversation", "conversations")));
    }
    if fresh > 0 {
        let verb = if fresh == 1 { "has" } else { "have" };
        text.push_str(&format!(" {} {verb} no saved session to reopen and will start fresh.", count(fresh, "conversation", "conversations")));
    }
    text
}

/// The Suspend Task confirmation, from its conversations still running.
pub(super) fn suspend_text(running: &[(Status, bool)]) -> String {
    let lead = match running.len() {
        0 => "None of its conversations is running. They stay; open one later to continue where it left off.".to_string(),
        1 => "Ends its 1 conversation. Open it later to continue where it left off.".to_string(),
        n => format!("Ends its {n} conversations. Open one later to continue where it left off."),
    };
    lead + &effects(running)
}

/// The Delete Task confirmation, from its conversations still running.
pub(super) fn delete_text(running: &[(Status, bool)]) -> String {
    let working = running.iter().filter(|(s, _)| *s == Status::Running).count();
    let mut text = "Ends its conversations and removes the task. Its worktree, branch and files stay.".to_string();
    if working > 0 {
        let verb = if working == 1 { "is" } else { "are" };
        text.push_str(&format!(" {} {verb} working on a turn right now; that work stops.", count(working, "conversation", "conversations")));
    }
    text
}

/// The Remove Project confirmation, from its task count and its conversations still running.
pub(super) fn remove_text(tasks: usize, running: &[(Status, bool)]) -> String {
    format!(
        "Suspends its {} and removes the project from the sidebar. Its files are not touched.{}",
        count(tasks, "task", "tasks"),
        effects(running)
    )
}

/// (status, reopens exactly) of each conversation in `conversations` that has not ended.
fn running(conversations: &[Conversation]) -> Vec<(Status, bool)> {
    conversations
        .iter()
        .filter(|c| c.status != Status::Exited)
        .map(|c| {
            let exact = bca::agent::load(&c.agent).ok().flatten().is_some_and(|r| bca::app_session::resumable_later(&r));
            (c.status, exact)
        })
        .collect()
}

/// The conversation context menu's task items: Task Details…, then Suspend Task… or, when suspended, Resume Task.
pub(super) fn task_menu(menu: PopupMenu, this: WeakEntity<Workspace>, conv: &Conversation) -> PopupMenu {
    let task = conv.task.clone();
    let menu_owner = this.clone();
    let details = {
        let (this, task) = (this.clone(), task.clone());
        PopupMenuItem::new("Task Details…").on_click(move |_, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.open_task_details(task.clone(), window, cx));
        })
    };
    let toggle = if conv.suspended {
        PopupMenuItem::new("Resume Task").on_click(move |_, _, cx| {
            let _ = this.update(cx, |ws, cx| ws.resume_task(&task, cx));
        })
    } else {
        PopupMenuItem::new("Suspend Task…").on_click(move |_, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.confirm_suspend_task(task.clone(), window, cx));
        })
    };
    let delete = {
        let (this, task) = (menu_owner.clone(), conv.task.clone());
        PopupMenuItem::new("Delete Task…").on_click(move |_, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.confirm_delete_task(task.clone(), window, cx));
        })
    };
    let menu = menu.item(details).item(toggle).item(delete);
    if !conv.isolated {
        return menu;
    }
    // Isolated: sign the agent in inside a container with the project's home volume (kept for its next starts).
    let menu = menu.item(PopupMenuItem::separator());
    ["claude", "codex"].into_iter().fold(menu, |menu, kind| {
        let (this, agent) = (menu_owner.clone(), conv.agent.clone());
        let label = if kind == "claude" { "Sign In to Claude in the Container" } else { "Sign In to Codex in the Container" };
        menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.isolated_sign_in(agent.clone(), kind, window, cx));
        }))
    })
}

impl Workspace {
    /// Opens a terminal tab signing `kind` in inside a container of `agent`'s project (off the UI thread: it asks
    /// Docker and starts a terminal).
    fn isolated_sign_in(&mut self, agent: String, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.core.clone();
        cx.spawn_in(window, async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move {
                    let p = bca::sandbox::load(&core.cfg.home, &agent).ok_or("This conversation is not isolated.")?;
                    core.isolation_sign_in(&p.project, kind)
                })
                .await;
            let _ = this.update_in(cx, |ws, window, cx| {
                match started {
                    Ok(changed) => {
                        ws.sections = crate::model::build(&ws.core);
                        if let Some(agent) = changed.agent {
                            ws.open_agent(&agent, window, cx);
                        }
                    }
                    Err(e) => ws.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// The project row's Remove Project… item.
pub(super) fn remove_project_item(this: WeakEntity<Workspace>, project: &Project) -> PopupMenuItem {
    let (path, name) = (project.path.clone(), project.name.clone());
    PopupMenuItem::new("Remove Project…").on_click(move |_, window, cx| {
        let _ = this.update(cx, |ws, cx| ws.confirm_remove_project(path.clone(), name.clone(), window, cx));
    })
}

impl Workspace {
    /// Asks, then suspends the task.
    pub(super) fn confirm_suspend_task(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.core.tasks_load().ok().and_then(|f| f.tasks.into_iter().find(|t| t.id == id)).map(|t| t.name).unwrap_or_default();
        let detail = suspend_text(&running(&self.task_conversations(&id)));
        let done = "Suspended. Open a conversation to continue it.";
        self.confirm(&format!("Suspend “{name}”?"), &detail, "Suspend Task", done, Vec::new(), window, cx, move |core| core.task_suspend(&id));
    }

    /// Asks, then ends the task's conversations, closes their tabs and deletes the task.
    pub(super) fn confirm_delete_task(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.core.tasks_load().ok().and_then(|f| f.tasks.into_iter().find(|t| t.id == id)).map(|t| t.name).unwrap_or_default();
        let conversations = self.task_conversations(&id);
        let detail = delete_text(&running(&conversations));
        let close = conversations.into_iter().map(|c| c.agent).collect();
        self.confirm(&format!("Delete “{name}”?"), &detail, "Delete Task", "Task deleted.", close, window, cx, move |core| core.task_delete(&id));
    }

    /// Asks, then suspends every task of the project and removes it from the sidebar.
    pub(super) fn confirm_remove_project(&mut self, path: String, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let tasks = self.core.tasks_load().map(|f| f.tasks.iter().filter(|t| t.project == path).count()).unwrap_or_default();
        let conversations: Vec<Conversation> =
            self.all_projects().find(|p| p.path == path).map(|p| p.conversations.clone()).unwrap_or_default();
        let detail = remove_text(tasks, &running(&conversations));
        let done = "Removed. Its tasks are suspended.";
        self.confirm(&format!("Remove “{name}”?"), &detail, "Remove Project", done, Vec::new(), window, cx, move |core| core.project_remove(&path));
    }

    /// Clears the task's suspended mark (Resume Task, or opening one of its conversations).
    pub(super) fn resume_task(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Err(e) = self.core.task_resume(id) {
            self.error = Some(e.into());
        }
        self.refresh(cx);
    }

    /// A warning prompt with `ok` and Cancel; on `ok`, runs `job` off the UI thread (ending agents takes seconds).
    fn confirm(
        &mut self,
        title: &str,
        detail: &str,
        ok: &'static str,
        done: &'static str,
        close: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        job: impl FnOnce(&AppCore) -> Result<TaskFile, String> + Send + 'static,
    ) {
        let answer = window.prompt(PromptLevel::Warning, title, Some(detail), &[ok, "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let Some(this) = this.upgrade() else { return };
            let core = this.update(cx, |ws, cx| {
                ws.notice = Some("Ending the conversations…".into());
                ws.error = None;
                cx.notify();
                ws.core.clone()
            });
            let result = cx.background_executor().spawn(async move { job(&core) }).await;
            this.update(cx, |ws, cx| {
                match result {
                    Ok(_) => {
                        ws.notice = Some(done.into());
                        for i in (0..ws.tabs.len()).rev() {
                            if close.contains(&ws.tabs[i].agent) {
                                ws.close_tab(i, cx);
                            }
                        }
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suspend_confirmation_says_what_ends_and_what_starts_fresh() {
        assert_eq!(
            suspend_text(&[(Status::NeedsReply, true), (Status::Idle, true)]),
            "Ends its 2 conversations. Open one later to continue where it left off."
        );
        let text = suspend_text(&[(Status::Running, true)]);
        assert!(text.starts_with("Ends its 1 conversation. Open it later"), "{text}");
        assert!(text.contains("1 conversation is working on a turn right now"), "{text}");
        let text = suspend_text(&[(Status::NeedsReply, false), (Status::Running, false)]);
        assert!(text.contains("2 conversations have no saved session to reopen and will start fresh"), "{text}");
        assert!(suspend_text(&[]).starts_with("None of its conversations is running"));
    }

    #[test]
    fn the_remove_confirmation_counts_the_tasks() {
        assert_eq!(
            remove_text(3, &[]),
            "Suspends its 3 tasks and removes the project from the sidebar. Its files are not touched."
        );
        assert!(remove_text(1, &[(Status::Running, true)]).starts_with("Suspends its 1 task and"));
    }
}
