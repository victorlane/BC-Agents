//! The New Task sheet (Ctrl+Shift+N / ⌘N): pick a project (Starred, then Frequent and Recent, then folders found on
//! this machine, then any folder), an agent and how it may act, and start. Design canvas artboard 2.

use bca::launch::Permissions;
use bca_app_core::AppCore;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, PathPromptOptions,
    Render, SharedString, Styled, Window, div, prelude::*, px, rgb,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use std::sync::Arc;

/// What the sheet reports to the workspace.
pub enum NewTaskEvent {
    /// A conversation was started: open it.
    Started(String),
    Cancelled,
}

#[derive(Clone)]
struct Choice {
    path: String,
    name: String,
    detail: String,
    group: &'static str,
}

pub struct NewTaskSheet {
    core: Arc<AppCore>,
    query: Entity<InputState>,
    choices: Vec<Choice>,
    selected: usize,
    agents: Vec<(String, String)>,
    agent: usize,
    permissions: Permissions,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<NewTaskEvent> for NewTaskSheet {}

impl Focusable for NewTaskSheet {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

const KIND_KEY: &str = "last-agent-kind";

impl NewTaskSheet {
    pub fn new(core: Arc<AppCore>, preselect: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search projects"));
        query.update(cx, |q, cx| q.focus(window, cx));
        cx.subscribe(&query, |this: &mut Self, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.selected = 0;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.start(cx),
            _ => {}
        })
        .detach();

        let mut choices = Vec::new();
        if let Ok(sections) = core.project_sections(&[]) {
            for (group, rows) in [("Starred", sections.starred), ("Frequent and Recent", [sections.frequent, sections.recent].concat()), ("Projects", sections.all)] {
                for row in rows {
                    choices.push(Choice { detail: parent_of(&row.path), path: row.path, name: row.name, group });
                }
            }
        }
        // Folders on this machine that have no tasks yet: scanned in the background, appended when found.
        let scan_core = core.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { scan_core.projects_scan(false) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                for p in found.projects.into_iter().take(200) {
                    if sheet.choices.iter().any(|c| same_path(&c.path, &p.path)) {
                        continue;
                    }
                    let detail = format!("{}{}", parent_of(&p.path), if p.git { " · Git repository" } else { "" });
                    sheet.choices.push(Choice { path: p.path, name: p.name, detail, group: "On This Computer" });
                }
                cx.notify();
            });
        })
        .detach();

        let agents: Vec<(String, String)> = bca_app_core::clis::report()
            .agents
            .into_iter()
            .filter(|a| a.path.is_some())
            .map(|a| (a.kind, a.name))
            .collect();
        let last = std::fs::read_to_string(core.cfg.home.join(KIND_KEY)).unwrap_or_default();
        let agent = agents.iter().position(|(k, _)| *k == last.trim()).unwrap_or(0);
        let selected = preselect.and_then(|p| choices.iter().position(|c| same_path(&c.path, &p))).unwrap_or(0);
        let permissions = core.permissions_get();
        NewTaskSheet { core, query, choices, selected, agents, agent, permissions, error: None, focus: cx.focus_handle() }
    }

    fn visible(&self, cx: &gpui::App) -> Vec<(usize, &Choice)> {
        let q = self.query.read(cx).value().to_lowercase();
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, c)| q.is_empty() || c.name.to_lowercase().contains(&q) || c.path.to_lowercase().contains(&q))
            .take(60)
            .collect()
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible(cx);
        let Some((_, choice)) = visible.get(self.selected.min(visible.len().saturating_sub(1))) else {
            self.error = Some("Pick a project first.".into());
            cx.notify();
            return;
        };
        let Some((kind, _)) = self.agents.get(self.agent).cloned() else {
            self.error = Some("No agent CLI is installed.".into());
            cx.notify();
            return;
        };
        let path = choice.path.clone();
        let _ = std::fs::write(self.core.cfg.home.join(KIND_KEY), &kind);
        if self.core.permissions_get() != self.permissions || !self.core.permissions_chosen() {
            let _ = self.core.permissions_set(self.permissions);
        }
        match self.core.task_new(&path, "", &kind, None, None) {
            Ok(changed) => {
                let _ = self.core.project_opened(&path);
                cx.emit(match changed.agent {
                    Some(agent) => NewTaskEvent::Started(agent),
                    None => NewTaskEvent::Cancelled,
                });
            }
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
        }
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                let path = bca::platform::simplify(path).to_string_lossy().into_owned();
                let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
                sheet.choices.insert(0, Choice { detail: parent_of(&path), path, name, group: "Chosen" });
                sheet.selected = 0;
                cx.notify();
            });
        })
        .detach();
    }

    fn row(&self, ix: usize, choice: &Choice, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (bg, fg, sub) = if selected {
            (theme.primary, theme.primary_foreground, theme.primary_foreground.opacity(0.85))
        } else {
            (gpui::transparent_black(), theme.foreground, theme.muted_foreground)
        };
        h_flex()
            .id(("choice", ix))
            .h(px(40.))
            .px(px(8.))
            .gap(px(10.))
            .rounded(px(6.))
            .bg(bg)
            .text_color(fg)
            .when(!selected, |r| r.hover(|s| s.bg(theme.list_hover)))
            .child(Icon::new(IconName::Folder).size(px(16.)).text_color(if selected { fg } else { theme.primary }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().font_weight(gpui::FontWeight::MEDIUM).child(choice.name.clone()))
                    .child(div().truncate().text_size(px(11.)).text_color(sub).child(choice.detail.clone())),
            )
            .on_click(cx.listener(move |sheet, _, _, cx| {
                sheet.selected = ix;
                cx.notify();
            }))
            .into_any_element()
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim_end_matches(['/', '\\']).replace('\\', "/").to_lowercase();
    norm(a) == norm(b)
}

fn parent_of(path: &str) -> String {
    let home = bca::platform::home_dir().to_string_lossy().into_owned();
    crate::model::project_parent(path, &home)
}

impl Render for NewTaskSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let visible: Vec<(usize, Choice)> = self.visible(cx).into_iter().map(|(i, c)| (i, c.clone())).collect();
        let selected = self.selected.min(visible.len().saturating_sub(1));
        let mut list = v_flex().id("choices").max_h(px(300.)).overflow_y_scroll().p(px(6.)).gap(px(1.));
        let mut group = "";
        for (pos, (_, choice)) in visible.iter().enumerate() {
            if choice.group != group {
                group = choice.group;
                list = list.child(
                    div().px(px(8.)).pt(px(8.)).pb(px(2.)).text_size(px(11.)).font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground).child(group),
                );
            }
            list = list.child(self.row(pos, choice, pos == selected, cx));
        }
        if visible.is_empty() {
            list = list.child(div().p(px(10.)).text_color(theme.muted_foreground).child("No matching project."));
        }
        let mut agents = h_flex().gap(px(6.)).flex_wrap();
        for (i, (_, name)) in self.agents.iter().enumerate() {
            let on = i == self.agent;
            agents = agents.child(
                div()
                    .id(("agent", i))
                    .px(px(10.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if on { theme.primary } else { theme.input })
                    .bg(if on { theme.primary.opacity(0.1) } else { theme.background })
                    .child(name.clone())
                    .on_click(cx.listener(move |sheet, _, _, cx| {
                        sheet.agent = i;
                        cx.notify();
                    })),
            );
        }
        let bypass = self.permissions == Permissions::Bypass;
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .bg(gpui::black().opacity(0.12))
            .child(
                v_flex()
                    .track_focus(&self.focus)
                    .w(px(540.))
                    .rounded(px(12.))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .px(px(20.))
                            .pt(px(18.))
                            .pb(px(6.))
                            .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child("New Task"))
                            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child("Choose where the agent works.")),
                    )
                    .child(
                        v_flex()
                            .px(px(20.))
                            .py(px(10.))
                            .gap(px(8.))
                            .child(div().text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child("Project"))
                            .child(Input::new(&self.query))
                            .child(
                                v_flex()
                                    .rounded(px(9.))
                                    .bg(theme.muted)
                                    .child(list)
                                    .child(
                                        h_flex()
                                            .id("choose-folder")
                                            .h(px(34.))
                                            .px(px(14.))
                                            .gap(px(10.))
                                            .border_t_1()
                                            .border_color(theme.border)
                                            .text_color(theme.primary)
                                            .child(Icon::new(IconName::Plus).size(px(14.)))
                                            .child("Choose Another Folder…")
                                            .on_click(cx.listener(|sheet, _, _, cx| sheet.choose_folder(cx))),
                                    ),
                            )
                            .child(div().pt(px(6.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child("Agent"))
                            .child(agents)
                            .child(
                                h_flex()
                                    .id("permissions")
                                    .pt(px(6.))
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .size(px(14.))
                                            .rounded(px(3.))
                                            .border_1()
                                            .border_color(if bypass { rgb(0xc2410c).into() } else { theme.input })
                                            .bg(if bypass { rgb(0xc2410c).into() } else { theme.background })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(bypass, |b| b.child(Icon::new(IconName::Check).size(px(11.)).text_color(rgb(0xffffff)))),
                                    )
                                    .child("No confirmation (agents run commands without asking)")
                                    .on_click(cx.listener(|sheet, _, _, cx| {
                                        sheet.permissions =
                                            if sheet.permissions == Permissions::Bypass { Permissions::Own } else { Permissions::Bypass };
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when_some(self.error.clone(), |c, e| c.child(div().px(px(20.)).pb(px(6.)).text_color(rgb(0xc2410c)).child(e)))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.))
                            .px(px(20.))
                            .py(px(12.))
                            .bg(theme.muted)
                            .border_t_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .id("cancel")
                                    .px(px(14.))
                                    .h(px(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.input)
                                    .bg(theme.background)
                                    .child("Cancel")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(NewTaskEvent::Cancelled))),
                            )
                            .child(
                                div()
                                    .id("start")
                                    .px(px(16.))
                                    .h(px(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Start")
                                    .on_click(cx.listener(|sheet, _, _, cx| sheet.start(cx))),
                            ),
                    ),
            )
    }
}
