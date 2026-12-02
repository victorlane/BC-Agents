//! Bots and Roles (the Tauri app's pinned rows, `botpicker.ts` and `botportraits.ts`): the Project Manager and the
//! Daily Analysis, each a resident conversation in its own folder, and the companion bots (join, chat, edit,
//! remove). Which agent each one runs is remembered in `ui.json`.

use crate::page::{self, Look, PageEvent};
use bca_app_core::AppCore;
use bca_app_core::bots::{Profile, ResidentBot};
use bca_app_core::tasks::Changed;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::collections::HashMap;
use std::sync::Arc;

/// A pinned role.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Pm,
    Daily,
}

impl Role {
    fn key(self) -> &'static str {
        match self {
            Role::Pm => "pm",
            Role::Daily => "daily",
        }
    }
}

struct EditBot {
    id: String,
    name: Entity<InputState>,
    purpose: Entity<InputState>,
}

pub struct BotsPage {
    core: Arc<AppCore>,
    /// Installed agents (kind, name).
    agents: Vec<(String, String)>,
    bots: Vec<ResidentBot>,
    /// Folder of each role, and its running conversation.
    roles: HashMap<&'static str, (String, Option<String>)>,
    running: HashMap<String, Option<String>>,
    kinds: std::collections::BTreeMap<String, String>,
    date: Entity<InputState>,
    editing: Option<EditBot>,
    busy: bool,
    note: Option<SharedString>,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for BotsPage {}

impl BotsPage {
    pub fn new(core: Arc<AppCore>, agents: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let today = bca_app_core::daily::today();
        let date = cx.new(|cx| InputState::new(window, cx).default_value(today).placeholder("YYYY-MM-DD"));
        let kinds = crate::settings::load(&core.cfg.home).kinds;
        let mut page = BotsPage {
            core,
            agents,
            bots: Vec::new(),
            roles: HashMap::new(),
            running: HashMap::new(),
            kinds,
            date,
            editing: None,
            busy: false,
            note: None,
            error: None,
        };
        page.refresh(cx);
        // The workspace reads the installed CLIs at start; opened before that finished, read them here.
        if page.agents.is_empty() {
            let core = page.core.clone();
            cx.spawn(async move |this, cx| {
                let report = cx.background_executor().spawn(async move { core.clis_report() }).await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |p, cx| {
                    p.agents = page::installed_agents(&report.agents);
                    cx.notify();
                });
            })
            .detach();
        }
        page
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let core = &self.core;
        match core.bot_list() {
            Ok(bots) => self.bots = bots,
            Err(e) => self.error = Some(e.into()),
        }
        for (role, dir) in [("pm", core.pm_dir()), ("daily", core.daily_dir())] {
            match dir {
                Ok(dir) => {
                    let agent = core.agent_in(&dir);
                    self.roles.insert(role, (dir, agent));
                }
                Err(e) => self.error = Some(e.into()),
            }
        }
        self.running = self.bots.iter().map(|b| (b.id.clone(), core.agent_in(&b.dir))).collect();
        cx.notify();
    }

    fn kind_for(&self, key: &str) -> Option<String> {
        let saved = self.kinds.get(key).filter(|k| self.agents.iter().any(|(a, _)| a == *k)).cloned();
        saved.or_else(|| self.agents.first().map(|(k, _)| k.clone()))
    }

    fn set_kind(&mut self, key: String, kind: String, cx: &mut Context<Self>) {
        let _ = crate::settings::set_kind(&self.core.cfg.home, &key, &kind);
        self.kinds.insert(key, kind);
        cx.notify();
    }

    /// Starts (or shows) a role's or a bot's conversation off the UI thread, then opens it.
    fn launch(&mut self, key: String, dir: String, open: impl FnOnce(&AppCore, &str) -> Result<Changed, String> + Send + 'static, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(Some(agent)) = self.running.get(&key).cloned().or_else(|| self.roles.values().find(|(d, _)| *d == dir).map(|(_, a)| a.clone())) {
            cx.emit(PageEvent::OpenAgent(agent));
            return;
        }
        let Some(kind) = self.kind_for(&key) else {
            self.error = Some("No agent CLI is installed.".into());
            cx.notify();
            return;
        };
        let _ = crate::settings::set_kind(&self.core.cfg.home, &key, &kind);
        self.busy = true;
        self.error = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let changed = open(&core, &kind)?;
                    Ok::<_, String>(changed.agent.or_else(|| core.agent_in(&dir)))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |page, cx| {
                page.busy = false;
                match result {
                    Ok(Some(agent)) => {
                        cx.emit(PageEvent::Refresh);
                        cx.emit(PageEvent::OpenAgent(agent));
                    }
                    Ok(None) => page.error = Some("The conversation did not start.".into()),
                    Err(e) => page.error = Some(e.into()),
                }
                page.refresh(cx);
            });
        })
        .detach();
    }

    fn open_role(&mut self, role: Role, cx: &mut Context<Self>) {
        let Some((dir, _)) = self.roles.get(role.key()).cloned() else { return };
        self.launch(
            role.key().to_string(),
            dir,
            move |core, kind| match role {
                Role::Pm => core.pm_open(kind, None, None),
                Role::Daily => core.daily_open(kind, None, None),
            },
            cx,
        );
    }

    fn open_bot(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.iter().find(|b| b.id == id) else { return };
        let dir = bot.dir.clone();
        let key = format!("bot:{id}");
        if let Some(Some(agent)) = self.running.get(&id).cloned() {
            cx.emit(PageEvent::OpenAgent(agent));
            return;
        }
        self.launch(key, dir, move |core, kind| core.bot_open(&id, kind, None, None), cx);
    }

    fn request_daily(&mut self, cx: &mut Context<Self>) {
        let date = self.date.read(cx).value().to_string();
        match self.core.daily_request(&date) {
            Ok(agent) => {
                self.note = Some(format!("Asked for the analysis of {}. It is sent when the conversation is free.", date.trim()).into());
                self.error = None;
                cx.emit(PageEvent::OpenAgent(agent));
            }
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    fn join(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let result = if on { self.core.bot_join(id) } else { self.core.bot_leave(id) };
        match result {
            Ok(bots) => {
                self.bots = bots;
                cx.emit(PageEvent::Refresh);
            }
            Err(e) => self.error = Some(e.into()),
        }
        self.refresh(cx);
    }

    fn edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.iter().find(|b| b.id == id) else { return };
        let (n, p) = (bot.name.clone(), bot.purpose.clone());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(n));
        let purpose = cx.new(|cx| InputState::new(window, cx).default_value(p));
        name.update(cx, |s, cx| s.focus(window, cx));
        self.editing = Some(EditBot { id, name, purpose });
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.editing else { return };
        let Some(bot) = self.bots.iter().find(|b| b.id == edit.id) else { return };
        let profile = Profile {
            name: edit.name.read(cx).value().to_string(),
            purpose: edit.purpose.read(cx).value().to_string(),
            appearance: bot.appearance.clone(),
        };
        match self.core.bot_save(&edit.id, profile) {
            Ok(bots) => {
                self.bots = bots;
                self.editing = None;
                self.error = None;
                cx.emit(PageEvent::Refresh);
            }
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    // ---- Drawing ---------------------------------------------------------------------------------------------------

    fn kind_chips(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let current = self.kind_for(key);
        let mut row = h_flex().gap(px(6.)).flex_wrap();
        if self.agents.is_empty() {
            return page::note("No agent CLI installed.", cx);
        }
        for (kind, name) in &self.agents {
            let (k, kind) = (key.to_string(), kind.clone());
            row = row.child(page::chip(
                SharedString::from(format!("kind-{key}-{kind}")),
                name.clone(),
                current.as_deref() == Some(kind.as_str()),
                cx,
                cx.listener(move |p, _, _, cx| p.set_kind(k.clone(), kind.clone(), cx)),
            ));
        }
        row.into_any_element()
    }

    fn role_card(&self, role: Role, title: &str, about: &str, icon: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let running = self.roles.get(role.key()).and_then(|(_, a)| a.clone());
        let mut card = page::card(cx)
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(40.))
                            .flex_none()
                            .rounded(px(10.))
                            .bg(theme.primary.opacity(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(page::icon(icon).size(px(20.)).text_color(theme.primary)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title.to_string()))
                            .child(page::note(about.to_string(), cx)),
                    )
                    .child(page::button(
                        SharedString::from(format!("open-{}", role.key())),
                        if running.is_some() { "Open Conversation" } else { "Start" },
                        Look::Primary,
                        !self.busy,
                        cx,
                        cx.listener(move |p, _, _, cx| p.open_role(role, cx)),
                    )),
            );
        if running.is_none() {
            card = card.child(page::field("Agent", self.kind_chips(role.key(), cx), cx));
        } else {
            card = card.child(page::note("Running. Its instructions are in its folder's CLAUDE.md / AGENTS.md.", cx));
        }
        if role == Role::Daily {
            card = card.child(
                h_flex()
                    .gap(px(8.))
                    .child(div().w(px(120.)).flex_none().text_color(theme.muted_foreground).child("Analyze day"))
                    .child(div().w(px(140.)).child(Input::new(&self.date)))
                    .child(page::button(
                        "daily-request",
                        "Request Analysis",
                        Look::Plain,
                        running.is_some(),
                        cx,
                        cx.listener(|p, _, _, cx| p.request_daily(cx)),
                    ))
                    .when(running.is_none(), |r| r.child(page::note("Start it first.", cx))),
            );
            card = card.child(page::note(
                "Scheduled analyses are not installed by BC Agents; a scheduler can run `bca tell` for that.",
                cx,
            ));
        }
        card.into_any_element()
    }

    fn bot_card(&self, bot: &ResidentBot, cx: &mut Context<Self>) -> AnyElement {
        let running = self.running.get(&bot.id).cloned().flatten();
        let id = bot.id.clone();
        let editing = self.editing.as_ref().filter(|e| e.id == bot.id);
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(12.))
                .child(gpui::img(crate::assets::portrait(bot)).size(px(44.)).rounded(px(22.)).flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(bot.name.clone()))
                        .child(page::note(bot.purpose.clone(), cx)),
                )
                .when(bot.joined, |r| {
                    let (chat, edit, leave) = (id.clone(), id.clone(), id.clone());
                    r.child(page::button(
                        SharedString::from(format!("chat-{id}")),
                        if running.is_some() { "Open Conversation" } else { "Chat" },
                        Look::Primary,
                        !self.busy,
                        cx,
                        cx.listener(move |p, _, _, cx| p.open_bot(chat.clone(), cx)),
                    ))
                    .child(page::button(
                        SharedString::from(format!("edit-{id}")),
                        "Edit",
                        Look::Plain,
                        editing.is_none(),
                        cx,
                        cx.listener(move |p, _, w, cx| p.edit(edit.clone(), w, cx)),
                    ))
                    .child(page::button(
                        SharedString::from(format!("leave-{id}")),
                        "Remove",
                        Look::Danger,
                        true,
                        cx,
                        cx.listener(move |p, _, _, cx| p.join(&leave, false, cx)),
                    ))
                })
                .when(!bot.joined, |r| {
                    let join = id.clone();
                    r.child(page::button(
                        SharedString::from(format!("join-{id}")),
                        "Add to My Bots",
                        Look::Plain,
                        true,
                        cx,
                        cx.listener(move |p, _, _, cx| p.join(&join, true, cx)),
                    ))
                }),
        );
        if let Some(edit) = editing {
            card = card
                .child(page::field("Name", Input::new(&edit.name), cx))
                .child(page::field("Role", Input::new(&edit.purpose), cx))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .pl(px(130.))
                        .child(page::button("bot-save", "Save", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.save_edit(cx))))
                        .child(page::button("bot-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                            p.editing = None;
                            cx.notify();
                        }))),
                );
        } else if bot.joined && running.is_none() {
            card = card.child(page::field("Agent", self.kind_chips(&format!("bot:{}", bot.id), cx), cx));
        }
        card.into_any_element()
    }
}

impl Render for BotsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = page::frame(
            "bots",
            "Bots and Roles",
            Some("Resident conversations, each in its own folder with its own instructions.".into()),
            cx,
        );
        if let Some(e) = self.error.clone() {
            body = body.child(page::error(e));
        }
        if let Some(n) = self.note.clone() {
            body = body.child(page::note(n, cx));
        }
        body = body
            .child(page::section("Project Manager", cx))
            .child(self.role_card(
                Role::Pm,
                "Project Manager",
                "Watches every conversation for you: what's waiting, what's running, where each task stands. Passes messages on when you ask.",
                "briefcase",
                cx,
            ))
            .child(page::section("Daily Analysis", cx))
            .child(self.role_card(
                Role::Daily,
                "Daily Analysis",
                "Sums up each project's progress and blockers for a day; security, cloud machine and usage reports need their sources set up.",
                "calendar-check",
                cx,
            ));
        let (joined, others): (Vec<&ResidentBot>, Vec<&ResidentBot>) = self.bots.iter().partition(|b| b.joined);
        body = body.child(page::section("My Bots", cx));
        if joined.is_empty() {
            body = body.child(page::note("No bots yet. Add one below.", cx));
        }
        for bot in joined {
            body = body.child(self.bot_card(bot, cx));
        }
        if !others.is_empty() {
            body = body.child(page::section("Add a Bot", cx));
            for bot in others {
                body = body.child(self.bot_card(bot, cx));
            }
        }
        body
    }
}
