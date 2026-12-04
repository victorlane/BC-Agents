//! The New Task sheet (Ctrl+Shift+N / ⌘N): pick a project (Starred, then Frequent and Recent, then folders found on
//! this machine, then any folder), an agent and how it may act, and start. Design canvas artboard 2.

use bca::launch::Permissions;
use bca::sandbox::Sandbox;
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
    /// A conversation was started on another machine (its name there): open it in a tab.
    StartedOn(bca_app_core::remote::RemoteMac, String),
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
    /// Opening a bot or a pinned role instead of a project.
    bot_mode: bool,
    bots: Vec<BotChoice>,
    bot_selected: usize,
    busy: bool,
    agents: Vec<(String, String)>,
    agent: usize,
    permissions: Permissions,
    /// Each agent of the task works in a Git worktree and branch of its own (in a Git project).
    worktree: bool,
    /// Joined machines, for Run on; `run_on` None is this computer.
    machines: Vec<bca_app_core::remote::RemoteMac>,
    run_on: Option<usize>,
    /// Run in, as picked; `None` follows the selected project's default (`defaults`).
    sandbox: Option<Sandbox>,
    /// Each project's default for new tasks, by path.
    defaults: std::collections::HashMap<String, Sandbox>,
    /// What a long start is doing (building the agent image).
    status: Option<SharedString>,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<NewTaskEvent> for NewTaskSheet {}

impl Focusable for NewTaskSheet {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(crate) const KIND_KEY: &str = "last-agent-kind";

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
        // A folder with no tasks yet (a Quick Task's) is offered first, and without a worktree when it has no Git.
        let mut worktree = true;
        if let Some(p) = preselect.as_ref().filter(|p| !choices.iter().any(|c| same_path(&c.path, p))) {
            let name = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
            choices.insert(0, Choice { detail: parent_of(p), path: p.clone(), name, group: "New" });
            worktree = std::path::Path::new(p).join(".git").exists();
        }
        let selected = preselect.and_then(|p| choices.iter().position(|c| same_path(&c.path, &p))).unwrap_or(0);
        let permissions = core.permissions_get();
        let bots = Self::load_bots(&core);
        let machines = core.remote_macs_load().unwrap_or_default();
        NewTaskSheet {
            machines,
            run_on: None,
            sandbox: None,
            defaults: bca_app_core::projects::load(&core.cfg.home).entries.into_iter().map(|(p, e)| (p, e.sandbox)).collect(),
            status: None,
            core,
            query,
            choices,
            selected,
            bot_mode: false,
            bots,
            bot_selected: 0,
            busy: false,
            agents,
            agent,
            permissions,
            worktree,
            error: None,
            focus: cx.focus_handle(),
        }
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
        if self.busy {
            return;
        }
        let Some((kind, _)) = self.agents.get(self.agent).cloned() else {
            self.error = Some("No agent CLI is installed.".into());
            cx.notify();
            return;
        };
        if self.bot_mode {
            if self.core.permissions_get() != self.permissions || !self.core.permissions_chosen() {
                let _ = self.core.permissions_set(self.permissions);
            }
            self.start_bot(kind, cx);
            return;
        }
        let visible = self.visible(cx);
        let Some((_, choice)) = visible.get(self.selected.min(visible.len().saturating_sub(1))) else {
            self.error = Some("Pick a project first.".into());
            cx.notify();
            return;
        };
        let path = choice.path.clone();
        if let Some(mac) = self.run_on.and_then(|i| self.machines.get(i)).cloned() {
            self.start_on(mac, path, kind, cx);
            return;
        }
        self.start_in(path, kind, cx);
    }

    /// Starts a task in `path` at once, with the last agent used and the project's defaults (a project's
    /// New Task Here). The sheet shows the launch's progress, or its error.
    pub fn start_here(&mut self, path: String, cx: &mut Context<Self>) {
        match self.agents.get(self.agent).cloned() {
            Some((kind, _)) => self.start_in(path, kind, cx),
            None => {
                self.error = Some("No agent CLI is installed.".into());
                cx.notify();
            }
        }
    }

    fn start_in(&mut self, path: String, kind: String, cx: &mut Context<Self>) {
        let _ = std::fs::write(self.core.cfg.home.join(KIND_KEY), &kind);
        if self.core.permissions_get() != self.permissions || !self.core.permissions_chosen() {
            let _ = self.core.permissions_set(self.permissions);
        }
        // Off the UI thread: a launch can wait for project memory's server to come up, an isolated one for Docker
        // and, the first time, for the agent image to build (its progress shows in the sheet).
        let core = self.core.clone();
        let worktree = self.worktree;
        let sandbox = self.sandbox.or_else(|| self.defaults.get(&path).copied()).unwrap_or_default();
        if sandbox == Sandbox::Isolated {
            self.busy = true;
            self.error = None;
            self.status = Some("Starting the container…".into());
            cx.notify();
            let watch = self.core.clone();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    let Some(this) = this.upgrade() else { return };
                    let build = watch.image_build_state();
                    let busy = this.update(cx, |sheet, cx| {
                        if sheet.busy && build.running {
                            sheet.status = Some(format!("Building the agent image (first use, a few minutes): {}", build.line).into());
                            cx.notify();
                        }
                        sheet.busy
                    });
                    if !busy {
                        return;
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move {
                    let changed = core.task_new_in(&path, "", &kind, None, None, worktree, sandbox)?;
                    let _ = core.project_opened(&path);
                    Ok::<_, String>(changed.agent)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.busy = false;
                sheet.status = None;
                match started {
                    Ok(agent) => cx.emit(match agent {
                        Some(agent) => NewTaskEvent::Started(agent),
                        None => NewTaskEvent::Cancelled,
                    }),
                    Err(e) => {
                        sheet.error = Some(e.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Where the task will run: as picked, else the selected project's default.
    fn run_in(&self, cx: &gpui::App) -> Sandbox {
        if let Some(picked) = self.sandbox {
            return picked;
        }
        let visible = self.visible(cx);
        visible
            .get(self.selected.min(visible.len().saturating_sub(1)))
            .and_then(|(_, c)| self.defaults.get(&c.path).copied())
            .unwrap_or_default()
    }

    /// Starts the conversation on `mac`, in its checkout of the same repository as `path` (found by git origin), or
    /// in a copy made there for it.
    fn start_on(&mut self, mac: bca_app_core::remote::RemoteMac, path: String, kind: String, cx: &mut Context<Self>) {
        if !matches!(kind.as_str(), "claude" | "codex") {
            self.error = Some("Another machine can start Claude or Codex; pick one of those.".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        self.status = Some(format!("Getting the project ready on {}…", mac.name).into());
        cx.notify();
        let home = self.core.cfg.home.clone();
        let machine = mac.clone();
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move {
                    let remote = bca_app_core::fleet::remote_bin().ok_or("bca-remote was not found.")?;
                    // Its own checkout, or one cloned or copied there now.
                    let there = bca_app_core::fleet::provision(&home, &remote, &machine, std::path::Path::new(&path))?;
                    bca_app_core::fleet::start_on(&home, &remote, &machine, &there, &kind)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.busy = false;
                sheet.status = None;
                match started {
                    Ok(name) => cx.emit(NewTaskEvent::StartedOn(mac, name)),
                    Err(e) => {
                        sheet.error = Some(e.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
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

/// A resident conversation the sheet can open instead of a project (the web app's bot picker).
#[derive(Clone)]
struct BotChoice {
    /// `pm`, `daily` or `bot:<id>`: also the key of its remembered agent kind.
    key: String,
    name: String,
    purpose: String,
    portrait: Option<SharedString>,
    icon: &'static str,
}

impl NewTaskSheet {
    fn load_bots(core: &AppCore) -> Vec<BotChoice> {
        let mut out = vec![
            BotChoice {
                key: "pm".into(),
                name: "Project Manager".into(),
                purpose: "Watches every conversation and passes messages on.".into(),
                portrait: None,
                icon: "briefcase",
            },
            BotChoice {
                key: "daily".into(),
                name: "Daily Analysis".into(),
                purpose: "Sums up each project's progress and blockers for a day.".into(),
                portrait: None,
                icon: "calendar-check",
            },
        ];
        for bot in core.bot_list().unwrap_or_default().into_iter().filter(|b| b.joined) {
            out.push(BotChoice {
                key: format!("bot:{}", bot.id),
                portrait: Some(crate::assets::portrait(&bot)),
                name: bot.name,
                purpose: bot.purpose,
                icon: "bot",
            });
        }
        out
    }

    fn mode_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let seg = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .flex_1()
                .h(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .text_size(px(12.))
                .when(on, |s| s.bg(theme.background).shadow_sm().font_weight(gpui::FontWeight::MEDIUM))
                .child(label)
        };
        h_flex()
            .p(px(2.))
            .rounded(px(8.))
            .bg(theme.muted)
            .child(seg("mode-project", "Project", !self.bot_mode).on_click(cx.listener(|s, _, _, cx| {
                s.bot_mode = false;
                cx.notify();
            })))
            .child(seg("mode-bot", "Bot or Role", self.bot_mode).on_click(cx.listener(|s, _, _, cx| {
                s.bot_mode = true;
                cx.notify();
            })))
            .into_any_element()
    }

    fn bot_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = v_flex().id("bots").max_h(px(300.)).overflow_y_scroll().p(px(6.)).gap(px(1.)).rounded(px(9.)).bg(theme.muted);
        for (i, b) in self.bots.iter().enumerate() {
            let on = i == self.bot_selected;
            let (fg, sub) = if on { (theme.primary_foreground, theme.primary_foreground.opacity(0.85)) } else { (theme.foreground, theme.muted_foreground) };
            let avatar: AnyElement = match &b.portrait {
                Some(p) => gpui::img(p.clone()).size(px(26.)).rounded(px(13.)).into_any_element(),
                None => crate::page::icon(b.icon).size(px(18.)).text_color(if on { fg } else { theme.primary }).into_any_element(),
            };
            list = list.child(
                h_flex()
                    .id(("bot", i))
                    .h(px(42.))
                    .px(px(8.))
                    .gap(px(10.))
                    .rounded(px(6.))
                    .when(on, |r| r.bg(theme.primary))
                    .when(!on, |r| r.hover(|s| s.bg(theme.list_hover)))
                    .text_color(fg)
                    .child(div().w(px(26.)).flex().justify_center().child(avatar))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_weight(gpui::FontWeight::MEDIUM).child(b.name.clone()))
                            .child(div().truncate().text_size(px(11.)).text_color(sub).child(b.purpose.clone())),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.bot_selected = i;
                        // The agent it ran last time, if still installed.
                        if let Some(key) = s.bots.get(i).map(|b| b.key.clone())
                            && let Some(kind) = crate::settings::load(&s.core.cfg.home).kinds.get(&key).cloned()
                            && let Some(pos) = s.agents.iter().position(|(k, _)| *k == kind)
                        {
                            s.agent = pos;
                        }
                        cx.notify();
                    })),
            );
        }
        list.into_any_element()
    }

    /// Opens the chosen role's or bot's conversation (started with the chosen agent if it is not running).
    fn start_bot(&mut self, kind: String, cx: &mut Context<Self>) {
        let Some(choice) = self.bots.get(self.bot_selected).cloned() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        let _ = crate::settings::set_kind(&self.core.cfg.home, &choice.key, &kind);
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (changed, dir) = match choice.key.as_str() {
                        "pm" => (core.pm_open(&kind, None, None)?, core.pm_dir()?),
                        "daily" => (core.daily_open(&kind, None, None)?, core.daily_dir()?),
                        key => {
                            let id = key.trim_start_matches("bot:");
                            let dir = core.bot_list()?.into_iter().find(|b| b.id == id).map(|b| b.dir).unwrap_or_default();
                            (core.bot_open(id, &kind, None, None)?, dir)
                        }
                    };
                    Ok::<_, String>(changed.agent.or_else(|| core.agent_in(&dir)))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.busy = false;
                match result {
                    Ok(Some(agent)) => cx.emit(NewTaskEvent::Started(agent)),
                    Ok(None) => {
                        sheet.error = Some("The conversation did not start.".into());
                        cx.notify();
                    }
                    Err(e) => {
                        sheet.error = Some(e.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

/// A checkbox row; `tint` colours it when on (the theme's primary colour otherwise).
fn checkbox(id: &'static str, on: bool, tint: Option<gpui::Hsla>, label: &'static str, cx: &gpui::App) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let tint = tint.unwrap_or(theme.primary);
    h_flex()
        .id(id)
        .pt(px(6.))
        .gap(px(8.))
        .child(
            div()
                .size(px(14.))
                .rounded(px(3.))
                .border_1()
                .border_color(if on { tint } else { theme.input })
                .bg(if on { tint } else { theme.background })
                .flex()
                .items_center()
                .justify_center()
                .when(on, |b| b.child(Icon::new(IconName::Check).size(px(11.)).text_color(rgb(0xffffff)))),
        )
        .child(label)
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
        let mode_switch = self.mode_switch(cx);
        let bot_list = self.bot_mode.then(|| self.bot_list(cx));
        // Run on: this computer or a joined machine.
        let run_on = (!self.machines.is_empty() && !self.bot_mode).then(|| {
            let mut row = h_flex().gap(px(6.)).flex_wrap();
            let names = std::iter::once((None, "This computer".to_string())).chain(self.machines.iter().enumerate().map(|(i, m)| (Some(i), m.name.clone())));
            for (key, name) in names {
                let on = self.run_on == key;
                row = row.child(crate::page::chip(("run-on", key.map_or(0, |i| i + 1)), name, on, cx, cx.listener(move |sheet, _, _, cx| {
                    sheet.run_on = key;
                    cx.notify();
                })));
            }
            v_flex().child(div().pt(px(6.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child("Run on")).child(row)
        });
        let mut agents = h_flex().gap(px(6.)).flex_wrap();
        for (i, (kind, name)) in self.agents.iter().enumerate() {
            let on = i == self.agent;
            agents = agents.child(
                div()
                    .id(("agent", i))
                    .px(px(10.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(crate::agentcards::mark(kind, name, 14., cx))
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
        // Run in: this computer, or isolated in a Docker container that sees only a clone of the project.
        let run_in = (!self.bot_mode && self.run_on.is_none()).then(|| {
            let current = self.run_in(cx);
            let mut row = h_flex().gap(px(6.)).flex_wrap();
            for (i, choice) in [Sandbox::Host, Sandbox::Isolated].into_iter().enumerate() {
                row = row.child(crate::page::chip(("run-in", i), choice.label(), current == choice, cx, cx.listener(move |sheet, _, _, cx| {
                    sheet.sandbox = Some(choice);
                    cx.notify();
                })));
            }
            let note = (current == Sandbox::Isolated).then(|| {
                div()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child("Runs in Docker as an unprivileged user, in a clone of its own; it cannot see this computer's files. It still reaches the network.")
            });
            v_flex().child(div().pt(px(6.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child("Run in")).child(row).children(note)
        });
        let bypass = self.permissions == Permissions::Bypass;
        let own_worktree = (!self.bot_mode && self.run_on.is_none()).then(|| {
            checkbox("own-worktree", self.worktree, None, "Own worktree: each agent works on a branch of its own (Git projects)", cx)
                .on_click(cx.listener(|sheet, _, _, cx| {
                    sheet.worktree = !sheet.worktree;
                    cx.notify();
                }))
        });
        div()
            .id("new-task-backdrop")
            .absolute()
            .inset_0()
            // The sheet is modal: clicks never reach the window behind, and a click beside the sheet keeps focus in it,
            // so Esc still closes it (a click inside, on a field, focuses that field as usual).
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|sheet, _, window, cx| {
                if !sheet.focus.contains_focused(window, cx) {
                    window.focus(&sheet.focus, cx);
                }
            }))
            // Esc closes the sheet, as Cancel does, wherever focus is in it (caught before the search field).
            .capture_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(NewTaskEvent::Cancelled);
                }
            }))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .pb(px(24.))
            .bg(gpui::black().opacity(0.12))
            .child(
                v_flex()
                    .track_focus(&self.focus)
                    .w(px(540.))
                    // Never taller than the window: the options scroll and Cancel/Start stay reachable.
                    .max_h_full()
                    .rounded(px(12.))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .flex_none()
                            .px(px(20.))
                            .pt(px(18.))
                            .pb(px(6.))
                            .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child("New Task"))
                            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child("Choose where the agent works.")),
                    )
                    .child(
                        v_flex()
                            .id("new-task-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(20.))
                            .py(px(10.))
                            .gap(px(8.))
                            .child(mode_switch)
                            .when_some(bot_list, |c, l| c.child(l))
                            .when(!self.bot_mode, |c| c.child(Input::new(&self.query)))
                            .when(!self.bot_mode, |c| c.child(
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
                            ))
                            .child(div().pt(px(6.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child("Agent"))
                            .child(agents)
                            .children(run_on)
                            .children(run_in)
                            .children(own_worktree)
                            .child(
                                checkbox("permissions", bypass, Some(rgb(0xc2410c).into()), "No confirmation (agents run commands without asking)", cx)
                                    .on_click(cx.listener(|sheet, _, _, cx| {
                                        sheet.permissions =
                                            if sheet.permissions == Permissions::Bypass { Permissions::Own } else { Permissions::Bypass };
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when_some(self.status.clone(), |c, s| c.child(div().flex_none().px(px(20.)).pb(px(6.)).text_size(px(12.)).text_color(theme.muted_foreground).truncate().child(s)))
                    .when_some(self.error.clone(), |c, e| c.child(div().flex_none().px(px(20.)).pb(px(6.)).text_color(rgb(0xc2410c)).child(e)))
                    .child(
                        h_flex()
                            .flex_none()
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
