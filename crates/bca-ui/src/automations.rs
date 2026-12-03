//! Automations: prompts BC Agents sends on a schedule or when something happens (`bca::automation`). Each row shows
//! when it runs, what it does, its next run and last result, with an on/off switch, Run Now, Edit, History and
//! Delete; the editor is a sheet over the page. Reading and saving run off the UI thread.

use crate::page::{self, Look, PageEvent};
use crate::runform::{self, Limits};
use bca::automation::{self, Action, Automation, DailyReports, Run, Summary, When};
use bca_app_core::AppCore;
use gpui::{AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState, TextareaState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    New,
    Tell,
    Command,
}

struct Editor {
    /// The automation being changed (its id and the fields the sheet does not show); a new one has no id.
    base: Automation,
    name: Entity<InputState>,
    when: Entity<TextareaState>,
    prompt: Entity<TextareaState>,
    kind: Kind,
    project: Entity<InputState>,
    agent: String,
    model: Entity<InputState>,
    worktree: bool,
    conversation: Entity<InputState>,
    command: Entity<InputState>,
    machine: Option<String>,
    limits: Limits,
    reports: Entity<InputState>,
    first_day: Entity<InputState>,
}

/// A run and what its conversation is doing now.
type RunState = (Run, Option<bca::status::Status>);

pub struct AutomationsPage {
    core: Arc<AppCore>,
    projects: Vec<String>,
    machines: Vec<String>,
    list: Vec<Summary>,
    /// Each webhook trigger's URL, by its token.
    urls: std::collections::HashMap<String, String>,
    /// The automation whose history is open, and its runs with their conversations' states.
    history: Option<(String, Vec<RunState>)>,
    editor: Option<Editor>,
    running: Vec<String>,
    /// A built-in automation was deleted, so Restore Built-ins shows.
    builtins_removed: bool,
    note: Option<SharedString>,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for AutomationsPage {}

impl AutomationsPage {
    pub fn new(core: Arc<AppCore>, projects: Vec<String>, cx: &mut Context<Self>) -> Self {
        let mut page = AutomationsPage { core, projects, machines: Vec::new(), list: Vec::new(), urls: Default::default(), history: None, editor: None, running: Vec::new(), builtins_removed: false, note: None, error: None };
        page.reload(cx);
        runform::follow(&page.core, cx, Self::reload);
        page
    }

    /// Reads the automations (and an open history) again, off the UI thread.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let core = self.core.clone();
        let open = self.history.as_ref().map(|(id, _)| id.clone());
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    let list = core.automations_list();
                    let history = open.map(|id| {
                        let records = automation::live_records();
                        let runs = core.automation_history(&id, 30).into_iter().map(|r| {
                            let state = r.outcome.agent().and_then(|a| records.iter().find(|x| x.name == a)).map(|x| x.status);
                            (r, state)
                        });
                        (id, runs.collect())
                    });
                    let urls = list
                        .iter()
                        .flatten()
                        .flat_map(|s| s.def.when.iter())
                        .filter_map(|w| match w {
                            When::Webhook { token } => core.webhook_url(token).map(|url| (token.clone(), url)),
                            _ => None,
                        })
                        .collect();
                    (list, history, core.machine_names(), urls, core.automation_builtins_removed())
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match read.0 {
                    Ok(list) => p.list = list,
                    Err(e) => p.error = Some(e.into()),
                }
                if p.history.as_ref().map(|(id, _)| id) == read.1.as_ref().map(|(id, _)| id) {
                    p.history = read.1;
                }
                p.machines = read.2;
                p.urls = read.3;
                p.builtins_removed = read.4;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs `change` off the UI thread, then reads again.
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
                p.reload(cx);
            });
        })
        .detach();
    }

    fn run_now(&mut self, id: String, cx: &mut Context<Self>) {
        if self.running.contains(&id) {
            return;
        }
        self.running.push(id.clone());
        self.error = None;
        self.note = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let run_id = id.clone();
            let result = cx.background_executor().spawn(async move { core.automation_run_now(&run_id) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.running.retain(|r| *r != id);
                match result {
                    Ok(run) => {
                        p.note = Some(format!("{}: {}", id, run.outcome.summary()).into());
                        if let (Some(agent), None) = (run.outcome.agent(), &run.machine) {
                            cx.emit(PageEvent::Refresh);
                            cx.emit(PageEvent::OpenAgent(agent.to_string()));
                        }
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                p.reload(cx);
            });
        })
        .detach();
    }

    fn toggle_history(&mut self, id: String, cx: &mut Context<Self>) {
        self.history = match &self.history {
            Some((open, _)) if *open == id => None,
            _ => Some((id, Vec::new())),
        };
        self.reload(cx);
    }

    fn open_editor(&mut self, def: Option<Automation>, window: &mut Window, cx: &mut Context<Self>) {
        let def = def.unwrap_or_else(|| Automation {
            when: vec![When::Daily { at: "09:00".into() }],
            action: Action::New { project: self.projects.first().cloned().unwrap_or_default(), agent: "claude".into(), model: None, effort: None, worktree: false },
            ..Automation::default()
        });
        let input = |text: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let text = text.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text))
        };
        let (kind, project, agent, model, worktree, conversation, command) = match &def.action {
            Action::New { project, agent, model, worktree, .. } => (Kind::New, project.clone(), agent.clone(), model.clone().unwrap_or_default(), *worktree, String::new(), String::new()),
            Action::Tell { conversation } => (Kind::Tell, String::new(), "claude".into(), String::new(), false, conversation.clone(), String::new()),
            Action::Command { args } => (Kind::Command, String::new(), "claude".into(), String::new(), false, String::new(), args.join(" ")),
        };
        let daily = def.daily.clone().unwrap_or_default();
        self.editor = Some(Editor {
            name: input(&def.name, "Name, such as Morning triage", window, cx),
            when: runform::textarea(3, &runform::whens_text(&def.when), "daily 09:10", window, cx),
            prompt: runform::textarea(5, &def.prompt, "What to ask. {date}, {yesterday} and {event} are filled in.", window, cx),
            kind,
            project: input(&project, "Project folder", window, cx),
            agent,
            model: input(&model, "Default model", window, cx),
            worktree,
            conversation: input(&conversation, "Conversation name, role:daily, role:pm or bot:NAME", window, cx),
            command: input(&command, "status --json", window, cx),
            machine: def.machine.clone(),
            limits: Limits::new(def.permissions, def.max_running, def.daily_cap, window, cx),
            reports: input(&daily.reports, "Reports folder (optional)", window, cx),
            first_day: input(&daily.first_day, "First day, YYYY-MM-DD", window, cx),
            base: def,
        });
        self.error = None;
        cx.notify();
    }

    /// The automation the sheet describes.
    fn edited(&self, editor: &Editor, cx: &Context<Self>) -> Result<Automation, String> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let (max_running, daily_cap) = editor.limits.numbers(cx)?;
        let action = match editor.kind {
            Kind::New => {
                let model = text(&editor.model);
                Action::New { project: text(&editor.project), agent: editor.agent.clone(), model: (!model.is_empty()).then_some(model), effort: None, worktree: editor.worktree }
            }
            Kind::Tell => Action::Tell { conversation: text(&editor.conversation) },
            Kind::Command => Action::Command { args: automation::split_words(text(&editor.command).trim_start_matches("bca ")) },
        };
        let daily = (editor.base.id == automation::DAILY_ID).then(|| DailyReports { reports: text(&editor.reports), first_day: text(&editor.first_day) }).filter(|d| !d.reports.is_empty());
        Ok(Automation {
            name: text(&editor.name),
            when: runform::parse_whens(&editor.when.read(cx).value())?,
            prompt: editor.prompt.read(cx).value().trim().to_string(),
            action,
            machine: editor.machine.clone(),
            permissions: editor.limits.permissions,
            max_running,
            daily_cap,
            daily,
            ..editor.base.clone()
        })
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let def = match self.edited(editor, cx) {
            Ok(def) => def,
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
                return;
            }
        };
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { core.automation_save(def) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match result {
                    Ok(saved) => {
                        p.editor = None;
                        p.error = None;
                        p.note = Some(format!("Saved {}.", saved.name).into());
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                p.reload(cx);
            });
        })
        .detach();
    }

    // ---- Drawing ---------------------------------------------------------------------------------------------------

    fn row(&self, s: &Summary, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let def = &s.def;
        let id = def.id.clone();
        let key = |what: &str| SharedString::from(format!("auto-{what}-{id}"));
        let whens: Vec<String> = def.when.iter().map(When::describe).collect();
        let when = if whens.is_empty() { "Only when run by hand".to_string() } else { whens.join(" · ") };
        let what = format!("{}{}", def.action.describe(), def.machine.as_ref().map(|m| format!(" on {m}")).unwrap_or_default());
        let running = self.running.contains(&id);
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(8.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(def.name.clone()))
                                .when(def.builtin, |r| r.child(page::note("Built in", cx))),
                        )
                        .child(page::note(when, cx))
                        .child(page::note(what, cx)),
                )
                .child({
                    let (i, on) = (id.clone(), def.enabled);
                    page::chip(key("on"), if on { "On" } else { "Off" }, on, cx, cx.listener(move |p, _, _, cx| {
                        let i = i.clone();
                        p.change(cx, move |core| core.automation_set_enabled(&i, !on));
                    }))
                })
                .child({
                    let i = id.clone();
                    page::button(key("run"), if running { "Running…" } else { "Run Now" }, Look::Primary, !running, cx, cx.listener(move |p, _, _, cx| p.run_now(i.clone(), cx)))
                })
                .child({
                    let d = def.clone();
                    page::button(key("edit"), "Edit", Look::Plain, true, cx, cx.listener(move |p, _, w, cx| p.open_editor(Some(d.clone()), w, cx)))
                })
                .child({
                    let i = id.clone();
                    page::button(key("history"), "History", Look::Plain, true, cx, cx.listener(move |p, _, _, cx| p.toggle_history(i.clone(), cx)))
                })
                .child({
                    let i = id.clone();
                    page::button(key("delete"), "Delete", Look::Danger, true, cx, cx.listener(move |p, _, _, cx| {
                        let i = i.clone();
                        p.change(cx, move |core| core.automation_remove(&i));
                    }))
                }),
        );
        let next = match s.next {
            Some(t) => format!("Next run {}", automation::format_time(t)),
            None if !def.enabled => "Off".to_string(),
            None => "No schedule: runs on its triggers or by hand".to_string(),
        };
        card = card.child(page::field("Next", div().text_size(px(12.)).child(next), cx));
        if let Some(last) = &s.last {
            card = card.child(page::field("Last", runform::run_row(last, s.last_state, cx), cx));
        }
        for when in &def.when {
            if let When::Webhook { token } = when {
                let url = self.urls.get(token).cloned().unwrap_or_else(|| "The URL appears once the endpoint has started.".into());
                let copy = url.clone();
                card = card.child(page::field(
                    "Webhook",
                    h_flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).child(url))
                        .child(page::button(key(&format!("copy-{token}")), "Copy", Look::Plain, true, cx, cx.listener(move |p, _, _, cx| {
                            if let Err(e) = p.core.clipboard_write(&copy) {
                                p.error = Some(e.into());
                            }
                            cx.notify();
                        }))),
                    cx,
                ));
            }
        }
        if let Some((open, runs)) = &self.history
            && *open == id
        {
            let mut list = v_flex().gap(px(4.)).pl(px(130.)).pt(px(4.)).border_t_1().border_color(theme.border);
            if runs.is_empty() {
                list = list.child(page::note("No runs yet.", cx));
            }
            for (run, state) in runs {
                list = list.child(runform::run_row(run, *state, cx));
            }
            card = card.child(list);
        }
        card.into_any_element()
    }

    fn editor_sheet(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let mut body = v_flex().gap(px(10.));
        body = body
            .child(page::field("Name", Input::new(&editor.name), cx))
            .child(page::field("When", v_flex().gap(px(4.)).child(runform::area(&editor.when)).child(page::note(runform::WHEN_HINT, cx)), cx));
        let kinds = [(Kind::New, "New conversation"), (Kind::Tell, "Send to a conversation"), (Kind::Command, "Run a bca command")];
        let mut kind_chips = h_flex().gap(px(6.));
        for (kind, label) in kinds {
            kind_chips = kind_chips.child(page::chip(SharedString::from(format!("auto-kind-{label}")), label, editor.kind == kind, cx, cx.listener(move |p, _, _, cx| {
                if let Some(e) = p.editor.as_mut() {
                    e.kind = kind;
                }
                cx.notify();
            })));
        }
        body = body.child(page::field("Does", kind_chips, cx));
        match editor.kind {
            Kind::New => {
                let mut projects = h_flex().gap(px(6.)).flex_wrap();
                for (i, path) in self.projects.iter().enumerate().take(12) {
                    let path = path.clone();
                    let label = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
                    projects = projects.child(page::chip(SharedString::from(format!("auto-project-{i}")), label, false, cx, cx.listener(move |p, _, w, cx| {
                        if let Some(e) = p.editor.as_ref() {
                            e.project.update(cx, |s, cx| s.set_value(path.clone(), w, cx));
                        }
                    })));
                }
                let mut agents = h_flex().gap(px(6.));
                for (agent, label) in [("claude", "Claude Code"), ("codex", "Codex")] {
                    agents = agents.child(page::chip(SharedString::from(format!("auto-agent-{agent}")), label, editor.agent == agent, cx, cx.listener(move |p, _, _, cx| {
                        if let Some(e) = p.editor.as_mut() {
                            e.agent = agent.to_string();
                        }
                        cx.notify();
                    })));
                }
                let worktree = editor.worktree;
                agents = agents.child(page::chip("auto-worktree", "Own worktree", worktree, cx, cx.listener(move |p, _, _, cx| {
                    if let Some(e) = p.editor.as_mut() {
                        e.worktree = !worktree;
                    }
                    cx.notify();
                })));
                body = body
                    .child(page::field("Project", v_flex().gap(px(4.)).child(Input::new(&editor.project)).child(projects), cx))
                    .child(page::field("Agent", agents, cx))
                    .child(page::field("Model", Input::new(&editor.model), cx));
            }
            Kind::Tell => body = body.child(page::field("Conversation", Input::new(&editor.conversation), cx)),
            Kind::Command => body = body.child(page::field("bca", Input::new(&editor.command), cx)).child(page::note(format!("Allowed: {}.", automation::ALLOWED_COMMANDS.join(", ")), cx)),
        }
        if editor.kind != Kind::Command {
            body = body.child(page::field("Prompt", runform::area(&editor.prompt), cx));
            let mut places = h_flex().gap(px(6.)).flex_wrap().child(page::chip("auto-here", "This computer", editor.machine.is_none(), cx, cx.listener(|p, _, _, cx| {
                if let Some(e) = p.editor.as_mut() {
                    e.machine = None;
                }
                cx.notify();
            })));
            for machine in &self.machines {
                let m = machine.clone();
                places = places.child(page::chip(SharedString::from(format!("auto-machine-{machine}")), machine.clone(), editor.machine.as_deref() == Some(machine), cx, cx.listener(move |p, _, _, cx| {
                    if let Some(e) = p.editor.as_mut() {
                        e.machine = Some(m.clone());
                    }
                    cx.notify();
                })));
            }
            body = body.child(page::field("Where", places, cx));
        }
        if editor.base.id == automation::DAILY_ID {
            body = body
                .child(page::field("Reports", Input::new(&editor.reports), cx))
                .child(page::field("From", Input::new(&editor.first_day), cx))
                .child(page::note("With a reports folder, each run asks for the oldest day since From whose YYYY-MM-DD.md is missing, three times at most per day.", cx));
        }
        for row in runform::limits_rows(&editor.limits, "auto", cx, |p: &mut Self, value| {
            if let Some(e) = p.editor.as_mut() {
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
                .child(page::button("auto-save", "Save", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.save(cx))))
                .child(page::button("auto-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                    p.editor = None;
                    p.error = None;
                    cx.notify();
                }))),
        );
        let title = if editor.base.id.is_empty() { "New Automation".to_string() } else { format!("Edit {}", editor.base.name) };
        runform::sheet("automation-sheet", title, body.into_any_element(), cx)
    }
}

impl Render for AutomationsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = page::frame("automations", "Automations", Some("Prompts BC Agents sends on a schedule or when something happens, while it is open.".into()), cx);
        if self.editor.is_none()
            && let Some(e) = self.error.clone()
        {
            body = body.child(page::error(e));
        }
        if let Some(n) = self.note.clone() {
            body = body.child(page::note(n, cx));
        }
        body = body.child(
            h_flex()
                .gap(px(8.))
                .child(page::button("auto-new", "New Automation", Look::Primary, true, cx, cx.listener(|p, _, w, cx| p.open_editor(None, w, cx))))
                .child(page::note("bca automation help does the same from a terminal.", cx)),
        );
        for s in &self.list {
            body = body.child(self.row(s, cx));
        }
        if self.builtins_removed {
            body = body.child(page::button("auto-restore", "Restore Built-ins", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                p.change(cx, |core| core.automation_restore_builtins());
            })));
        }
        let sheet = self.editor.as_ref().map(|e| self.editor_sheet(e, cx));
        div().relative().size_full().child(body).when_some(sheet, |d, s| d.child(s))
    }
}
