//! Bots (the Tauri app's pinned rows, `botpicker.ts` and `botportraits.ts`): the built-in ones, the Project Manager
//! and the Daily Analysis, each a resident conversation in its own folder (Daily Analysis also runs on the schedule
//! of its built-in automation); custom bots (`bca::bot`: a named agent setup for a recurring job, with next run, last
//! result, Run Now, Pause, Edit, its editor a sheet over the page); and the companion bots (join, chat, edit, remove).
//! Which agent each resident one runs is remembered in `ui.json`.

use crate::page::{self, Look, PageEvent};
use crate::runform::{self, Limits};
use bca::automation::{self, Summary, When};
use bca::bot::Bot;
use bca_app_core::AppCore;
use bca_app_core::automations::BotView;
use bca_app_core::bots::{Profile, ResidentBot};
use bca_app_core::tasks::Changed;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputState, TextareaState};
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

/// The sheet that makes or changes a custom bot.
struct BotEditor {
    /// Its name before this edit; `None` for a new bot.
    old: Option<String>,
    base: Bot,
    name: Entity<InputState>,
    project: Entity<InputState>,
    agent: String,
    model: Entity<InputState>,
    instructions: Entity<TextareaState>,
    prompt: Entity<TextareaState>,
    when: Entity<TextareaState>,
    worktree: bool,
    mcp: Vec<String>,
    own_memory: bool,
    commands: Entity<InputState>,
    limits: Limits,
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
    /// Built-in roles the user deleted (`ui.json`).
    hidden_roles: Vec<String>,
    date: Entity<InputState>,
    editing: Option<EditBot>,
    /// The sidebar's projects, for a custom bot's project.
    projects: Vec<String>,
    /// Custom bots with their next run and last result.
    custom: Vec<BotView>,
    /// The built-in Daily Analysis automation.
    daily: Option<Summary>,
    /// BC Agents' MCP servers, for a custom bot's tools.
    mcp: Vec<String>,
    bot_editor: Option<BotEditor>,
    running_bots: Vec<String>,
    busy: bool,
    note: Option<SharedString>,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for BotsPage {}

impl BotsPage {
    pub fn new(core: Arc<AppCore>, agents: Vec<(String, String)>, projects: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let today = bca_app_core::daily::today();
        let date = cx.new(|cx| InputState::new(window, cx).default_value(today).placeholder("YYYY-MM-DD"));
        let settings = crate::settings::load(&core.cfg.home);
        let (kinds, hidden_roles) = (settings.kinds, settings.hidden_roles);
        let mut page = BotsPage {
            core,
            agents,
            bots: Vec::new(),
            roles: HashMap::new(),
            running: HashMap::new(),
            kinds,
            hidden_roles,
            date,
            editing: None,
            projects,
            custom: Vec::new(),
            daily: None,
            mcp: Vec::new(),
            bot_editor: None,
            running_bots: Vec::new(),
            busy: false,
            note: None,
            error: None,
        };
        page.refresh(cx);
        page.reload_scheduled(cx);
        runform::follow(&page.core, cx, Self::reload_scheduled);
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

    // ---- Custom bots and the Daily Analysis schedule -----------------------------------------------------------------

    /// Reads the custom bots and the Daily Analysis automation again, off the UI thread.
    fn reload_scheduled(&mut self, cx: &mut Context<Self>) {
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    let daily = core.automations_list().map(|list| list.into_iter().find(|s| s.def.id == automation::DAILY_ID));
                    (core.custom_bots(), daily, core.mcp_names())
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.custom = read.0;
                match read.1 {
                    Ok(daily) => p.daily = daily,
                    Err(e) => p.error = Some(e.into()),
                }
                p.mcp = read.2;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs `change` off the UI thread, then reads again.
    /// Deletes (`hidden`) or restores a built-in role's card. The Daily Analysis takes its automation with it.
    fn set_role_hidden(&mut self, role: Role, hidden: bool, cx: &mut Context<Self>) {
        if let Err(e) = crate::settings::set_role_hidden(&self.core.cfg.home, role.key(), hidden) {
            self.error = Some(e.into());
        }
        self.hidden_roles.retain(|r| r != role.key());
        if hidden {
            self.hidden_roles.push(role.key().to_string());
        }
        if role == Role::Daily {
            self.change(cx, move |core| {
                if hidden {
                    core.automation_remove(automation::DAILY_ID).or_else(|e| if e.starts_with("No automation") { Ok(()) } else { Err(e) })
                } else {
                    core.automation_restore_builtins()
                }
            });
        }
        cx.notify();
    }

    fn role_hidden(&self, role: Role) -> bool {
        self.hidden_roles.iter().any(|r| r == role.key())
    }

    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&AppCore) -> Result<(), String> + Send + 'static) {
        let core = self.core.clone();
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { change(&core) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                if let Err(e) = result {
                    p.error = Some(e.into());
                }
                p.reload_scheduled(cx);
            });
        })
        .detach();
    }

    /// Run Now for automation `id` (a custom bot's `bot:<name>`, or the Daily Analysis).
    fn run_now(&mut self, id: String, cx: &mut Context<Self>) {
        if self.running_bots.contains(&id) {
            return;
        }
        self.running_bots.push(id.clone());
        self.error = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let run_id = id.clone();
            let result = cx.background_executor().spawn(async move { core.automation_run_now(&run_id) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.running_bots.retain(|r| *r != id);
                match result {
                    Ok(run) => {
                        p.note = Some(run.outcome.summary().into());
                        if let Some(agent) = run.outcome.agent() {
                            cx.emit(PageEvent::Refresh);
                            cx.emit(PageEvent::OpenAgent(agent.to_string()));
                        }
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                p.reload_scheduled(cx);
            });
        })
        .detach();
    }

    fn open_bot_editor(&mut self, bot: Option<Bot>, window: &mut Window, cx: &mut Context<Self>) {
        let old = bot.as_ref().map(|b| b.name.clone());
        let bot = bot.unwrap_or_else(|| Bot {
            project: self.projects.first().cloned().unwrap_or_default(),
            when: vec![When::Weekdays { at: "09:00".into() }],
            ..Bot::default()
        });
        let input = |text: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let text = text.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text))
        };
        self.bot_editor = Some(BotEditor {
            old,
            name: input(&bot.name, "Name: lowercase letters, digits, dashes", window, cx),
            project: input(&bot.project, "Project folder", window, cx),
            agent: bot.agent.clone(),
            model: input(bot.model.as_deref().unwrap_or_default(), "Default model", window, cx),
            instructions: runform::textarea(5, &bot.instructions, "Who it is and how it works; put before every run's prompt.", window, cx),
            prompt: runform::textarea(3, &bot.prompt, "What each run does. {date}, {yesterday} and {event} are filled in.", window, cx),
            when: runform::textarea(3, &runform::whens_text(&bot.when), "weekdays 09:00", window, cx),
            worktree: bot.worktree,
            mcp: bot.mcp.clone(),
            own_memory: bot.own_memory,
            commands: input(&bot.commands.join(", "), "status, tell", window, cx),
            limits: Limits::new(bot.permissions, bot.max_running, bot.daily_cap, window, cx),
            base: bot,
        });
        self.error = None;
        cx.notify();
    }

    fn save_bot(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.bot_editor else { return };
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let built = (|| {
            let (max_running, daily_cap) = editor.limits.numbers(cx)?;
            let model = text(&editor.model);
            Ok::<Bot, String>(Bot {
                name: text(&editor.name),
                project: text(&editor.project),
                agent: editor.agent.clone(),
                model: (!model.is_empty()).then_some(model),
                instructions: editor.instructions.read(cx).value().trim().to_string(),
                prompt: editor.prompt.read(cx).value().trim().to_string(),
                when: runform::parse_whens(&editor.when.read(cx).value())?,
                worktree: editor.worktree,
                mcp: editor.mcp.clone(),
                own_memory: editor.own_memory,
                permissions: editor.limits.permissions,
                commands: text(&editor.commands).split([',', ' ']).filter(|c| !c.is_empty()).map(str::to_string).collect(),
                max_running,
                daily_cap,
                ..editor.base.clone()
            })
        })();
        let bot = match built {
            Ok(bot) => bot,
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
                return;
            }
        };
        let old = editor.old.clone();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { core.custom_bot_save(&bot, old.as_deref()) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match result {
                    Ok(()) => {
                        p.bot_editor = None;
                        p.error = None;
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                p.reload_scheduled(cx);
            });
        })
        .detach();
    }

    fn custom_card(&self, view: &BotView, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let bot = &view.bot;
        let id = format!("bot:{}", bot.name);
        let key = |what: &str| SharedString::from(format!("custom-{what}-{}", bot.name));
        let whens: Vec<String> = bot.when.iter().map(When::describe).collect();
        let running = self.running_bots.contains(&id);
        let paused = bot.paused;
        let mut card = page::card(cx).child(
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
                        .child(page::icon("bot").size(px(20.)).text_color(theme.primary)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(bot.name.clone()))
                        .child(page::note(format!("{} in {}", bot.agent, automation::short_path(&bot.project)), cx))
                        .child(page::note(if whens.is_empty() { "Only when run by hand".to_string() } else { whens.join(" · ") }, cx)),
                )
                .child({
                    let i = id.clone();
                    page::button(key("run"), if running { "Running…" } else { "Run Now" }, Look::Primary, !running, cx, cx.listener(move |p, _, _, cx| p.run_now(i.clone(), cx)))
                })
                .child({
                    let i = id.clone();
                    page::button(key("pause"), if paused { "Resume" } else { "Pause" }, Look::Plain, true, cx, cx.listener(move |p, _, _, cx| {
                        let i = i.clone();
                        p.change(cx, move |core| core.automation_set_enabled(&i, paused));
                    }))
                })
                .child({
                    let b = bot.clone();
                    page::button(key("edit"), "Edit", Look::Plain, true, cx, cx.listener(move |p, _, w, cx| p.open_bot_editor(Some(b.clone()), w, cx)))
                })
                .child({
                    let name = bot.name.clone();
                    page::button(key("delete"), "Delete", Look::Danger, true, cx, cx.listener(move |p, _, _, cx| {
                        let name = name.clone();
                        p.change(cx, move |core| core.custom_bot_remove(&name));
                    }))
                }),
        );
        let next = match view.summary.next {
            Some(t) => format!("Next run {}", automation::format_time(t)),
            None if paused => "Paused".to_string(),
            None => "No schedule: runs on its triggers or by hand".to_string(),
        };
        card = card.child(page::field("Next", div().text_size(px(12.)).child(next), cx));
        if let Some(last) = &view.summary.last {
            card = card.child(page::field("Last", runform::run_row(last, view.summary.last_state, cx), cx));
        }
        card.into_any_element()
    }

    fn bot_sheet(&self, editor: &BotEditor, cx: &mut Context<Self>) -> AnyElement {
        let mut projects = h_flex().gap(px(6.)).flex_wrap();
        for (i, path) in self.projects.iter().enumerate().take(12) {
            let path = path.clone();
            let label = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
            projects = projects.child(page::chip(SharedString::from(format!("bot-project-{i}")), label, false, cx, cx.listener(move |p, _, w, cx| {
                if let Some(e) = p.bot_editor.as_ref() {
                    e.project.update(cx, |s, cx| s.set_value(path.clone(), w, cx));
                }
            })));
        }
        let mut agents = h_flex().gap(px(6.));
        for (agent, label) in [("claude", "Claude Code"), ("codex", "Codex")] {
            agents = agents.child(page::chip(SharedString::from(format!("bot-agent-{agent}")), label, editor.agent == agent, cx, cx.listener(move |p, _, _, cx| {
                if let Some(e) = p.bot_editor.as_mut() {
                    e.agent = agent.to_string();
                }
                cx.notify();
            })));
        }
        let worktree = editor.worktree;
        agents = agents.child(page::chip("bot-worktree", "Own worktree per run", worktree, cx, cx.listener(move |p, _, _, cx| {
            if let Some(e) = p.bot_editor.as_mut() {
                e.worktree = !worktree;
            }
            cx.notify();
        })));
        let mut tools = h_flex().gap(px(6.)).flex_wrap();
        if self.mcp.is_empty() {
            tools = tools.child(page::note("BC Agents has no MCP servers yet (MCP Servers page).", cx));
        }
        for name in &self.mcp {
            let on = editor.mcp.contains(name);
            let n = name.clone();
            tools = tools.child(page::chip(SharedString::from(format!("bot-mcp-{name}")), name.clone(), on, cx, cx.listener(move |p, _, _, cx| {
                if let Some(e) = p.bot_editor.as_mut() {
                    if on {
                        e.mcp.retain(|m| *m != n);
                    } else {
                        e.mcp.push(n.clone());
                    }
                }
                cx.notify();
            })));
        }
        let own = editor.own_memory;
        let memory = h_flex()
            .gap(px(6.))
            .child(page::chip("bot-memory-project", "The project's", !own, cx, cx.listener(|p, _, _, cx| {
                if let Some(e) = p.bot_editor.as_mut() {
                    e.own_memory = false;
                }
                cx.notify();
            })))
            .child(page::chip("bot-memory-own", "Its own bank", own, cx, cx.listener(|p, _, _, cx| {
                if let Some(e) = p.bot_editor.as_mut() {
                    e.own_memory = true;
                }
                cx.notify();
            })));
        let mut body = v_flex()
            .gap(px(10.))
            .child(page::field("Name", Input::new(&editor.name), cx))
            .child(page::field("Project", v_flex().gap(px(4.)).child(Input::new(&editor.project)).child(projects), cx))
            .child(page::field("Agent", agents, cx))
            .child(page::field("Model", Input::new(&editor.model), cx))
            .child(page::field("Instructions", runform::area(&editor.instructions), cx))
            .child(page::field("Each run", runform::area(&editor.prompt), cx))
            .child(page::field("When", v_flex().gap(px(4.)).child(runform::area(&editor.when)).child(page::note(runform::WHEN_HINT, cx)), cx))
            .child(page::field("MCP servers", v_flex().gap(px(4.)).child(tools).child(page::note("It gets exactly these, plus memory.", cx)), cx))
            .child(page::field("Memory", memory, cx))
            .child(page::field(
                "bca commands",
                v_flex().gap(px(4.)).child(Input::new(&editor.commands)).child(page::note(format!("Written into its instructions (not enforced). Allowed: {}.", automation::ALLOWED_COMMANDS.join(", ")), cx)),
                cx,
            ));
        for row in runform::limits_rows(&editor.limits, "bot", cx, |p: &mut Self, value| {
            if let Some(e) = p.bot_editor.as_mut() {
                e.limits.permissions = value;
            }
        }) {
            body = body.child(row);
        }
        if let Some(e) = self.error.clone() {
            body = body.child(page::error(e));
        }
        body = body.child(
            h_flex()
                .gap(px(8.))
                .pl(px(130.))
                .child(page::button("bot-sheet-save", "Save", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.save_bot(cx))))
                .child(page::button("bot-sheet-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                    p.bot_editor = None;
                    p.error = None;
                    cx.notify();
                }))),
        );
        let title = editor.old.as_ref().map_or_else(|| "New Bot".to_string(), |n| format!("Edit {n}"));
        runform::sheet("bot-sheet", title, body.into_any_element(), cx)
    }

    /// The Daily Analysis card's schedule: its built-in automation, with On/Off, Run Now and a link to edit it.
    fn daily_schedule(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = &self.daily else { return page::note("Reading its schedule…", cx) };
        let on = s.def.enabled;
        let whens: Vec<String> = s.def.when.iter().map(When::describe).collect();
        let next = s.next.map(|t| format!(" · next {}", automation::format_time(t))).unwrap_or_default();
        let id = s.def.id.clone();
        let running = self.running_bots.contains(&id);
        let mut col = v_flex().gap(px(6.)).child(
            h_flex()
                .gap(px(8.))
                .child(div().w(px(120.)).flex_none().text_color(cx.theme().muted_foreground).child("Schedule"))
                .child(div().flex_1().min_w_0().text_size(px(12.)).child(if on { format!("{}{next}", whens.join(" · ")) } else { "Off".to_string() }))
                .child({
                    let i = id.clone();
                    page::chip("daily-auto-on", if on { "On" } else { "Off" }, on, cx, cx.listener(move |p, _, _, cx| {
                        let i = i.clone();
                        p.change(cx, move |core| core.automation_set_enabled(&i, !on));
                    }))
                })
                .child({
                    let i = id.clone();
                    page::button("daily-auto-run", if running { "Running…" } else { "Run Now" }, Look::Plain, !running, cx, cx.listener(move |p, _, _, cx| p.run_now(i.clone(), cx)))
                })
                .child(page::button("daily-auto-edit", "Edit Schedule", Look::Plain, true, cx, cx.listener(|_, _, _, cx| cx.emit(PageEvent::OpenAutomations)))),
        );
        if let Some(last) = &s.last {
            col = col.child(page::field("Last", runform::run_row(last, s.last_state, cx), cx));
        }
        col.into_any_element()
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
                    ))
                    .child(page::button(
                        SharedString::from(format!("delete-{}", role.key())),
                        "Delete",
                        Look::Danger,
                        true,
                        cx,
                        cx.listener(move |p, _, _, cx| p.set_role_hidden(role, true, cx)),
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
            card = card.child(self.daily_schedule(cx));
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
            "Bots",
            Some("Built-in roles, your custom bots for recurring jobs, and companions; each with its own instructions.".into()),
            cx,
        );
        if let Some(e) = self.error.clone().filter(|_| self.bot_editor.is_none()) {
            body = body.child(page::error(e));
        }
        if let Some(n) = self.note.clone() {
            body = body.child(page::note(n, cx));
        }
        if !self.role_hidden(Role::Pm) {
            body = body.child(page::section("Project Manager", cx)).child(self.role_card(
                Role::Pm,
                "Project Manager",
                "Watches every conversation for you: what's waiting, what's running, where each task stands. Passes messages on when you ask.",
                "briefcase",
                cx,
            ));
        }
        if !self.role_hidden(Role::Daily) {
            body = body.child(page::section("Daily Analysis", cx)).child(self.role_card(
                Role::Daily,
                "Daily Analysis",
                "Sums up each project's progress and blockers for a day; security, cloud machine and usage reports need their sources set up.",
                "calendar-check",
                cx,
            ));
        }
        body = body.child(page::section("Custom Bots", cx)).child(
            h_flex()
                .gap(px(8.))
                .child(page::button("custom-new", "New Bot", Look::Primary, true, cx, cx.listener(|p, _, w, cx| p.open_bot_editor(None, w, cx))))
                .child(page::note("A named agent setup for a recurring job: its schedule, tools and memory. bca bot help does the same from a terminal.", cx)),
        );
        for view in &self.custom {
            body = body.child(self.custom_card(view, cx));
        }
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
        if !self.hidden_roles.is_empty() {
            body = body.child(page::button("roles-restore", "Restore Built-ins", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                p.set_role_hidden(Role::Pm, false, cx);
                p.set_role_hidden(Role::Daily, false, cx);
            })));
        }
        let sheet = self.bot_editor.as_ref().map(|e| self.bot_sheet(e, cx));
        div().relative().size_full().child(body).when_some(sheet, |d, s| d.child(s))
    }
}
