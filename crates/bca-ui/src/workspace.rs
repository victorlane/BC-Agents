//! The main window: an Apple-style sidebar of projects and their conversations, and the open conversations as tabs,
//! each a native terminal attached to its psmux/tmux session.

use crate::model::{self, Conversation, Project};
use bca::status::Status;
use bca_term::{GridSize, Session, TerminalView};
use gpui::{
    AnyElement, App, Context, Entity, Hsla, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use std::path::PathBuf;
use std::time::Duration;

struct OpenTab {
    agent: String,
    title: SharedString,
    view: Entity<TerminalView>,
}

pub struct Workspace {
    home: PathBuf,
    projects: Vec<Project>,
    tabs: Vec<OpenTab>,
    active: Option<usize>,
    error: Option<SharedString>,
}

impl Workspace {
    pub fn new(home: PathBuf, cx: &mut Context<Self>) -> Self {
        let projects = model::load(&home);
        // Agent records change through hooks; reload them every second until bca-app-core pushes changes.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1000)).await;
                let Some(this) = this.upgrade() else { break };
                this.update(cx, |ws, cx| {
                    ws.projects = model::load(&ws.home);
                    cx.notify();
                });
            }
        })
        .detach();
        Workspace { home, projects, tabs: Vec::new(), active: None, error: None }
    }

    fn open(&mut self, conv: &Conversation, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().position(|t| t.agent == conv.agent) {
            self.active = Some(i);
            cx.notify();
            return;
        }
        let tmux = bca::tmux::Tmux::from_env();
        let target = bca::agent::load(&conv.agent)
            .ok()
            .flatten()
            .ok_or_else(|| format!("{} has no record", conv.agent))
            .and_then(|rec| bca::app_session::attachment_target(&tmux, &rec).map_err(|e| e.to_string()));
        let (session, _pane) = match target {
            Ok(t) => t,
            Err(e) => {
                self.error = Some(format!("Could not open {}: {e}", conv.title).into());
                cx.notify();
                return;
            }
        };
        let bin = tmux.bin().to_string_lossy().into_owned();
        let spawned = Session::spawn(&bin, &["-L", &tmux.socket, "attach", "-t", &session], GridSize { cols: 120, rows: 34 });
        match spawned {
            Ok(s) => {
                let view = cx.new(|cx| TerminalView::new(s, window, cx));
                self.tabs.push(OpenTab { agent: conv.agent.clone(), title: conv.title.clone().into(), view });
                self.active = Some(self.tabs.len() - 1);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Could not start the terminal: {e}").into()),
        }
        cx.notify();
    }

    fn status_color(status: Status) -> Hsla {
        match status {
            Status::NeedsApproval | Status::NeedsReply => rgb(0xff9500).into(),
            Status::Running | Status::Starting => rgb(0x34c759).into(),
            Status::Idle => rgb(0x8e8e93).into(),
            Status::Exited => rgb(0xc7c7cc).into(),
        }
    }

    fn section(label: &str, cx: &App) -> AnyElement {
        div().px(px(10.)).pt(px(14.)).pb(px(4.)).text_size(px(11.)).font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground).child(label.to_string()).into_any_element()
    }

    fn project_row(&self, p: &Project, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let selected = self
            .active
            .and_then(|a| self.tabs.get(a))
            .is_some_and(|t| p.conversations.iter().any(|c| c.agent == t.agent));
        let theme = cx.theme();
        let (bg, fg, icon_color) = if selected {
            (theme.sidebar_primary, theme.sidebar_primary_foreground, theme.sidebar_primary_foreground)
        } else {
            (gpui::transparent_black(), theme.sidebar_foreground, theme.primary)
        };
        let waiting = p.waiting();
        let mut col = v_flex().gap(px(1.));
        col = col.child(
            h_flex()
                .id(("project", ix))
                .h(px(30.))
                .px(px(8.))
                .gap(px(8.))
                .rounded(px(7.))
                .bg(bg)
                .text_color(fg)
                .child(Icon::new(IconName::Folder).size(px(15.)).text_color(icon_color))
                .child(div().flex_1().truncate().font_weight(if selected { gpui::FontWeight::SEMIBOLD } else { gpui::FontWeight::NORMAL }).child(p.name.clone()))
                .when(waiting > 0, |row| {
                    row.child(
                        div().px(px(6.)).h(px(18.)).rounded(px(9.)).bg(rgb(0xff9500)).text_color(rgb(0xffffff)).text_size(px(11.))
                            .flex().items_center().child(waiting.to_string()),
                    )
                }),
        );
        for (ci, conv) in p.conversations.iter().enumerate() {
            let conv = conv.clone();
            let active = self.active.and_then(|a| self.tabs.get(a)).is_some_and(|t| t.agent == conv.agent);
            let theme = cx.theme();
            col = col.child(
                h_flex()
                    .id(SharedString::from(format!("conv-{ix}-{ci}")))
                    .ml(px(24.))
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .when(active, |r| r.bg(theme.primary.opacity(0.12)))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().size(px(7.)).rounded_full().bg(Self::status_color(conv.status)))
                    .child(div().flex_1().truncate().child(conv.title.clone()))
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(conv.kind.clone()))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open(&conv, window, cx))),
            );
        }
        col.into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let starred: Vec<&Project> = Vec::new();
        let mut recent: Vec<&Project> = self.projects.iter().collect();
        recent.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        let mut list = v_flex().id("projects").flex_1().overflow_y_scroll().px(px(8.)).gap(px(1.));
        if !starred.is_empty() {
            list = list.child(Self::section("Starred", cx));
        }
        list = list.child(Self::section("Projects", cx));
        for (ix, p) in self.projects.iter().enumerate() {
            list = list.child(self.project_row(p, ix, cx));
        }
        v_flex()
            .w(px(272.))
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex().h(px(44.)).px(px(16.)).gap(px(8.)).child(
                    div().flex_1().text_size(px(13.)).font_weight(gpui::FontWeight::SEMIBOLD).child("BC Agents"),
                ),
            )
            .child(
                div().px(px(12.)).pb(px(8.)).child(
                    h_flex()
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(7.))
                        .bg(theme.foreground.opacity(0.055))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::Search).size(px(13.)))
                        .child(if cfg!(windows) { "Search  Ctrl+Shift+P" } else { "Search  ⌘P" }),
                ),
            )
            .child(list)
            .child(
                h_flex()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(gpui::img(crate::assets::BMLABS_LOGO).h(px(18.)))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child("BC Agents")),
            )
    }

    fn main_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut tabs = h_flex().h(px(40.)).px(px(12.)).gap(px(4.)).border_b_1().border_color(theme.border).bg(theme.tab_bar);
        for (i, t) in self.tabs.iter().enumerate() {
            let active = self.active == Some(i);
            tabs = tabs.child(
                h_flex()
                    .id(("tab", i))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded(px(7.))
                    .when(active, |s| s.bg(theme.tab_active).shadow_sm())
                    .text_color(if active { theme.tab_active_foreground } else { theme.tab_foreground })
                    .child(t.title.clone())
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.active = Some(i);
                        cx.notify();
                    })),
            );
        }
        let body: AnyElement = match self.active.and_then(|i| self.tabs.get(i)) {
            Some(t) => div().flex_1().m(px(10.)).rounded(px(10.)).overflow_hidden().child(t.view.clone()).into_any_element(),
            None => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_color(theme.muted_foreground)
                .child(div().text_size(px(15.)).text_color(theme.foreground).child("No conversation open"))
                .child("Pick one in the sidebar.")
                .into_any_element(),
        };
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(theme.background)
            .child(tabs)
            .when_some(self.error.clone(), |c, e| c.child(div().px(px(16.)).py(px(8.)).text_color(rgb(0xc2410c)).child(e)))
            .child(body)
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .size_full()
            .font_family(theme.font_family.clone())
            .text_size(px(13.))
            .text_color(theme.foreground)
            .child(self.sidebar(cx))
            .child(self.main_area(cx))
    }
}
