//! The Progress page (the Tauri app's `progress.ts`): each task's goal file (Goal / Focus / Checklist / Notes) as a card
//! with its checklist, who has which line, and buttons to edit it, tell the task's conversations, or give a line to
//! one of them; then GOALS.md lists, the Workspace to-dos and WorkBuddy under "Other Lists".

use crate::page::{self, Look, PageEvent};
use bca::status::Status;
use bca_app_core::AppCore;
use bca_app_core::agents::AgentView;
use bca_app_core::goals::Goals;
use bca_app_core::progress::{self, ParsedTaskGoal, Row};

/// How much of a task's goal or focus a card shows; Edit shows all of it.
const GIST_CHARS: usize = 180;
use bca_app_core::taskgoals::{DeliveryState, Notification, TaskGoal};
use bca_app_core::tasks::TaskFile;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

struct Editing {
    id: String,
    state: Entity<TextareaState>,
    /// The file the typing is on top of; the task's conversations tick and annotate the same file.
    expected: String,
    conflict: Option<String>,
}

pub struct ProgressPage {
    core: Arc<AppCore>,
    tasks: TaskFile,
    task_goals: BTreeMap<String, TaskGoal>,
    /// Each task's latest sign-off line (`bca sign`), by task id.
    signoffs: BTreeMap<String, String>,
    goals: Goals,
    agents: Vec<AgentView>,
    open: HashSet<String>,
    picking: Option<(String, usize)>,
    editing: Option<Editing>,
    told: HashMap<String, String>,
    busy: HashSet<String>,
    others: bool,
    bare_open: bool,
    loaded: bool,
}

impl EventEmitter<PageEvent> for ProgressPage {}

fn notification_text(rows: &[Notification]) -> String {
    rows.iter()
        .map(|n| {
            let state = match n.state {
                DeliveryState::Queued => "queued, waiting to send",
                DeliveryState::Written => "written to the terminal",
                DeliveryState::Unknown => "delivery not confirmed, check the conversation",
                DeliveryState::Unavailable => "can't receive messages right now",
            };
            format!("{}{} {state}", if n.previous { "Previous owner " } else { "" }, n.agent)
        })
        .collect::<Vec<_>>()
        .join(". ")
}

fn agent_label(a: &AgentView) -> String {
    a.label.clone().or_else(|| a.title.clone()).unwrap_or_else(|| a.name.clone())
}

fn alive(a: &AgentView) -> bool {
    !a.exited && a.status != Status::Exited
}

fn tag_color(tag: progress::Tag) -> gpui::Hsla {
    match tag {
        progress::Tag::Doing => rgb(0x34c759).into(),
        progress::Tag::Next => rgb(0x006838).into(),
        progress::Tag::StoppedHere => rgb(0x8e8e93).into(),
        progress::Tag::Blocked => rgb(0xff9500).into(),
    }
}

fn tag_label(tag: progress::Tag) -> &'static str {
    match tag {
        progress::Tag::Doing => "In progress",
        progress::Tag::Next => "Next",
        progress::Tag::StoppedHere => "Stopped here",
        progress::Tag::Blocked => "Blocked",
    }
}

impl ProgressPage {
    pub fn new(core: Arc<AppCore>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Polls while the tab is open (the page's conversations tick their files as they go).
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                let core = page.update(cx, |p, _| p.core.clone());
                let read = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            core.tasks_load().unwrap_or_default(),
                            core.task_goals_get().unwrap_or_default(),
                            core.task_signoffs().unwrap_or_default(),
                            core.goals_get(),
                            core.agents_list(),
                        )
                    })
                    .await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    (p.tasks, p.task_goals, p.signoffs, p.goals, p.agents) = read;
                    // Development (`BCA_UI_DEMO=progress`): every card open for visual checks.
                    if !p.loaded && std::env::var("BCA_UI_DEMO").as_deref() == Ok("progress") {
                        p.open.extend(p.tasks.tasks.iter().map(|t| format!("task:{}", t.id)));
                    }
                    p.loaded = true;
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(8)).await;
            }
        })
        .detach();
        ProgressPage {
            core,
            tasks: TaskFile::default(),
            task_goals: BTreeMap::new(),
            signoffs: BTreeMap::new(),
            goals: Goals::default(),
            agents: Vec::new(),
            open: HashSet::new(),
            picking: None,
            editing: None,
            told: HashMap::new(),
            busy: HashSet::new(),
            others: false,
            bare_open: false,
            loaded: false,
        }
    }

    fn reload_goals(&mut self, cx: &mut Context<Self>) {
        if let Ok(g) = self.core.task_goals_get() {
            self.task_goals = g;
        }
        cx.notify();
    }

    fn task_label(&self, task: &bca_app_core::tasks::Task) -> String {
        if !task.name.is_empty() && !task.auto_name {
            return task.name.clone();
        }
        task.agents
            .iter()
            .find_map(|n| self.agents.iter().find(|a| &a.name == n).map(agent_label))
            .or_else(|| (!task.name.is_empty()).then(|| task.name.clone()))
            .unwrap_or_else(|| progress::project_name(&task.project))
    }

    /// The line under a task's title: its latest sign-off.
    fn signoff(&self, id: &str) -> Option<String> {
        self.signoffs.get(id).map(|line| format!("Sign-off: {line}"))
    }

    // ---- Actions ---------------------------------------------------------------------------------------------------

    fn tell(&mut self, id: String, draft: bool, cx: &mut Context<Self>) {
        let key = format!("tell:{id}");
        if !self.busy.insert(key.clone()) {
            return;
        }
        let core = self.core.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let task_id = id.clone();
            let result = cx.background_executor().spawn(async move { core.task_goal_tell(&task_id, draft) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy.remove(&key);
                match result {
                    Ok(told) => {
                        let prefix = if draft { "Draft request handled. " } else { "" };
                        p.told.insert(id, format!("{prefix}{}", notification_text(&told.notifications)));
                    }
                    Err(e) => cx.emit(PageEvent::Error(e)),
                }
                p.reload_goals(cx);
            });
        })
        .detach();
    }

    fn assign(&mut self, id: String, index: usize, text: String, agent: String, called: String, cx: &mut Context<Self>) {
        let key = format!("{id}:{index}");
        if !self.busy.insert(key.clone()) {
            return;
        }
        let core = self.core.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (task_id, line, who) = (id.clone(), text.clone(), agent.clone());
            let result = cx.background_executor().spawn(async move { core.task_goal_assign(&task_id, index, &line, &who) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy.remove(&key);
                if p.picking.as_ref() == Some(&(id.clone(), index)) {
                    p.picking = None;
                }
                match result {
                    Ok(saved) => {
                        p.told.insert(
                            id.clone(),
                            format!("Assignment saved: \"{text}\" goes to {called}. {}", notification_text(&saved.notifications)),
                        );
                        p.task_goals.insert(id, saved.goal);
                    }
                    Err(e) => cx.emit(PageEvent::Error(e)),
                }
                p.reload_goals(cx);
            });
        })
        .detach();
    }

    fn start_edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.task_goals.get(&id).map(|g| g.text.clone()).unwrap_or_default();
        let shown = if text.trim().is_empty() { progress::GOAL_TEMPLATE.to_string() } else { text.clone() };
        let state = cx.new(|cx| TextareaState::new(window, cx).rows(14).default_value(shown));
        state.update(cx, |s, cx| s.focus(window, cx));
        self.open.insert(format!("task:{id}"));
        self.editing = Some(Editing { id, state, expected: text, conflict: None });
        cx.notify();
    }

    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.as_mut() else { return };
        let id = editing.id.clone();
        let mut submitted = editing.state.read(cx).value().to_string();
        let mut result = self.core.task_goal_save(&id, &editing.expected, &submitted);
        // Notes the conversations appended meanwhile are taken in once; any other change is left for the user.
        if let Ok(r) = &result
            && !r.saved
            && let Some(extra) = progress::appended_task_notes(&editing.expected, &r.goal.text, &[&submitted])
        {
            editing.expected = r.goal.text.clone();
            submitted.push_str(&extra);
            let text = submitted.clone();
            editing.state.update(cx, |s, cx| s.set_value(text, window, cx));
            result = self.core.task_goal_save(&id, &editing.expected, &submitted);
        }
        match result {
            Ok(r) => {
                editing.expected = r.goal.text.clone();
                self.task_goals.insert(id, r.goal.clone());
                if r.saved {
                    self.editing = None;
                } else {
                    editing.conflict = Some(r.goal.text);
                }
            }
            Err(e) => cx.emit(PageEvent::Error(e)),
        }
        cx.notify();
    }

    // ---- Drawing ---------------------------------------------------------------------------------------------------

    fn fold_head(&self, id: &'static str, label: String, extra: String, open: bool, cx: &mut Context<Self>, toggle: impl Fn(&mut Self) + 'static) -> AnyElement {
        let theme = cx.theme().clone();
        h_flex()
            .id(id)
            .w_full()
            .max_w(px(760.))
            .h(px(34.))
            .px(px(12.))
            .gap(px(8.))
            .rounded(px(8.))
            .hover(|s| s.bg(theme.list_hover))
            .child(div().w(px(10.)).text_color(theme.muted_foreground).child(if open { "▾" } else { "▸" }))
            .child(div().flex_1().font_weight(gpui::FontWeight::MEDIUM).child(label))
            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(extra))
            .on_click(cx.listener(move |p, _, _, cx| {
                toggle(p);
                cx.notify();
            }))
            .into_any_element()
    }

    fn row_line(&self, row: &Row, cx: &App) -> gpui::Div {
        let theme = cx.theme();
        let mark = div()
            .size(px(15.))
            .flex_none()
            .rounded(px(4.))
            .border_1()
            .border_color(if row.done { theme.primary } else { theme.input })
            .bg(if row.done { theme.primary } else { theme.background })
            .flex()
            .items_center()
            .justify_center()
            .when(row.done, |m| m.child(gpui_component::Icon::new(gpui_component::IconName::Check).size(px(11.)).text_color(theme.primary_foreground)));
        h_flex()
            .gap(px(8.))
            .min_h(px(24.))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(row.done, |t| t.text_color(theme.muted_foreground).line_through())
                    .when(row.tag.is_some(), |t| t.font_weight(gpui::FontWeight::MEDIUM))
                    .child(row.text.clone()),
            )
            .when_some(row.tag, |r, tag| {
                r.child(
                    div()
                        .px(px(7.))
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .rounded(px(9.))
                        .bg(tag_color(tag).opacity(0.14))
                        .text_color(tag_color(tag))
                        .text_size(px(11.))
                        .child(tag_label(tag)),
                )
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &self,
        key: String,
        title: String,
        sub: Option<String>,
        rows: Vec<Row>,
        agents: Vec<AgentView>,
        counts: Option<(usize, usize)>,
        goal: Option<(String, ParsedTaskGoal, Option<String>)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let opened = self.open.contains(&key);
        let (done, total) = counts.unwrap_or((rows.iter().filter(|r| r.done).count(), rows.len()));
        let unwritten = goal.as_ref().is_some_and(|(_, p, e)| e.is_none() && !p.written());
        let toggle_key = key.clone();
        let mut card = page::card(cx).child(
            h_flex()
                .id(SharedString::from(format!("head-{key}")))
                .gap(px(8.))
                .child(div().w(px(10.)).text_color(theme.muted_foreground).child(if opened { "▾" } else { "▸" }))
                .child(div().flex_1().min_w_0().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                .when(!unwritten && total > 0, |h| {
                    h.child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                div().w(px(80.)).h(px(5.)).rounded(px(3.)).bg(theme.border).child(
                                    div().h_full().rounded(px(3.)).bg(theme.primary).w(px(80. * progress::percent(done, total) as f32 / 100.)),
                                ),
                            )
                            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(format!("{done}/{total}"))),
                    )
                })
                .on_click(cx.listener(move |p, _, _, cx| {
                    if !p.open.remove(&toggle_key) {
                        p.open.insert(toggle_key.clone());
                    }
                    cx.notify();
                })),
        );
        if let Some((_, _, Some(error))) = &goal {
            card = card.child(page::error(if opened { error.clone() } else { "Couldn't read the task file".into() }));
            return card.into_any_element();
        }
        if let Some(sub) = sub {
            card = card.child(page::note(sub, cx));
        }
        if let Some((_, parsed, _)) = &goal
            && !unwritten
        {
            if !opened {
                let gist = if parsed.focus.is_empty() { &parsed.end } else { &parsed.focus };
                let gist = progress::summary(gist, GIST_CHARS);
                if !gist.is_empty() {
                    card = card.child(div().pl(px(18.)).min_w_0().whitespace_normal().text_size(px(12.)).text_color(theme.muted_foreground).child(gist));
                }
            } else {
                for (label, text) in [("Goal", &parsed.end), ("Focus", &parsed.focus)] {
                    if !text.is_empty() {
                        card = card.child(
                            h_flex()
                                .pl(px(18.))
                                .gap(px(8.))
                                .items_start()
                                .child(div().w(px(44.)).flex_none().text_size(px(12.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(theme.primary).child(label))
                                .child(div().flex_1().min_w_0().whitespace_normal().child(progress::summary(text, GIST_CHARS))),
                        );
                    }
                }
            }
        }
        if !opened {
            return card.into_any_element();
        }
        if let (Some((id, _, _)), Some(editing)) = (&goal, &self.editing)
            && &editing.id == id
        {
            return card.child(self.editor(editing, cx)).into_any_element();
        }
        // Two conversations can carry the same topic; then their names tell them apart.
        let labels: Vec<String> = agents.iter().map(agent_label).collect();
        let called = |a: &AgentView| {
            let l = agent_label(a);
            if labels.iter().filter(|x| **x == l).count() > 1 { format!("{l} · {}", a.name) } else { l }
        };
        // Only Claude and Codex conversations can be handed a line (the others cannot be sent a queued message).
        let mut hands: Vec<&AgentView> = if goal.is_some() { agents.iter().filter(|a| a.kind == "claude" || a.kind == "codex").collect() } else { Vec::new() };
        hands.sort_by(|a, b| a.name.cmp(&b.name));
        let mut list = v_flex().pl(px(18.)).gap(px(2.));
        for (index, row) in rows.iter().enumerate() {
            let mut line = self.row_line(row, cx);
            if let Some((id, _, _)) = &goal
                && !(row.done && row.owner.is_none())
            {
                let owner = agents.iter().find(|a| Some(&a.name) == row.owner.as_ref());
                let who = owner.map(&called).or_else(|| row.owner.clone());
                if row.done || hands.is_empty() {
                    if let Some(who) = who {
                        let name = owner.map(|o| o.name.clone());
                        line = line.child(
                            div()
                                .id(SharedString::from(format!("owner-{id}-{index}")))
                                .px(px(8.))
                                .h(px(20.))
                                .flex()
                                .items_center()
                                .rounded(px(10.))
                                .bg(theme.primary.opacity(0.1))
                                .text_size(px(11.))
                                .child(who)
                                .when_some(name, |b, name| b.on_click(cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenAgent(name.clone()))))),
                        );
                    }
                } else {
                    let pick_key = (id.clone(), index);
                    let busy = self.busy.contains(&format!("{id}:{index}"));
                    let label = who.unwrap_or_else(|| "Assign…".into());
                    line = line.child(page::chip(
                        SharedString::from(format!("give-{id}-{index}")),
                        label,
                        self.picking.as_ref() == Some(&pick_key),
                        cx,
                        cx.listener(move |p, _, _, cx| {
                            if !busy {
                                p.picking = if p.picking.as_ref() == Some(&pick_key) { None } else { Some(pick_key.clone()) };
                                cx.notify();
                            }
                        }),
                    ));
                    if self.picking.as_ref() == Some(&(id.clone(), index)) {
                        list = list.child(line);
                        let mut pick = h_flex().pl(px(23.)).gap(px(6.)).flex_wrap();
                        for a in &hands {
                            let (tid, text, name, who) = (id.clone(), row.text.clone(), a.name.clone(), called(a));
                            pick = pick.child(page::chip(
                                SharedString::from(format!("hand-{id}-{index}-{}", a.name)),
                                format!("{who} · {:?}", a.status),
                                false,
                                cx,
                                cx.listener(move |p, _, _, cx| p.assign(tid.clone(), index, text.clone(), name.clone(), who.clone(), cx)),
                            ));
                        }
                        list = list.child(pick);
                        continue;
                    }
                }
            }
            list = list.child(line);
        }
        card = card.child(list);
        if let Some((id, parsed, _)) = goal {
            if !parsed.notes.is_empty() {
                card = card.child(div().pl(px(18.)).pt(px(4.)).text_size(px(12.)).font_weight(gpui::FontWeight::SEMIBOLD).child("Notes"));
                let mut notes = v_flex().pl(px(18.)).gap(px(2.));
                for n in &parsed.notes {
                    notes = notes.child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(format!("• {n}")));
                }
                card = card.child(notes);
            }
            let written = !unwritten;
            let (edit_id, tell_id) = (id.clone(), id.clone());
            let busy = self.busy.contains(&format!("tell:{id}"));
            let mut bar = h_flex().pl(px(18.)).pt(px(4.)).gap(px(8.)).flex_wrap();
            bar = bar
                .child(page::button(
                    SharedString::from(format!("edit-{id}")),
                    if written { "Edit" } else { "Write It Myself" },
                    Look::Plain,
                    true,
                    cx,
                    cx.listener(move |p, _, w, cx| p.start_edit(edit_id.clone(), w, cx)),
                ))
                .child(page::button(
                    SharedString::from(format!("tell-{id}")),
                    if written { "Tell This Task's Conversations" } else { "Ask a Conversation to Draft" },
                    Look::Plain,
                    !busy,
                    cx,
                    cx.listener(move |p, _, _, cx| p.tell(tell_id.clone(), !written, cx)),
                ));
            if let Some(note) = self.told.get(&id) {
                bar = bar.child(page::note(note.clone(), cx));
            }
            card = card.child(bar);
        }
        card.into_any_element()
    }

    fn editor(&self, editing: &Editing, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap(px(8.))
            .child(Textarea::new(&editing.state).h(px(280.)))
            .when_some(editing.conflict.clone(), |c, now| {
                c.child(page::error(
                    "A conversation changed this file while you were editing, so it wasn't saved. Below is the file as it is now; merge what you want to keep into the editor above, then save.",
                ))
                .child(
                    div()
                        .id("conflict")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(cx.theme().background)
                        .text_size(px(12.))
                        .child(now),
                )
            })
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(page::button("goal-save", "Save", Look::Primary, true, cx, cx.listener(|p, _, w, cx| p.save_edit(w, cx))))
                    .child(page::button("goal-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                        p.editing = None;
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }
}

use gpui::App;

impl Render for ProgressPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = page::frame("progress", "Progress", Some("Where each task is going, and what is done.".into()), cx);
        if !self.loaded {
            return body.child(page::note("Reading…", cx));
        }
        let order = self.tasks.task_order.clone();
        let mut tasks: Vec<&bca_app_core::tasks::Task> = self.tasks.tasks.iter().collect();
        // The sidebar's dragged order within a project first, else newest first.
        tasks.sort_by(|a, b| {
            let pos = |t: &bca_app_core::tasks::Task| order.get(&t.project).and_then(|ids| ids.iter().position(|i| *i == t.id));
            a.project.cmp(&b.project).then_with(|| pos(a).cmp(&pos(b))).then_with(|| b.created_at.cmp(&a.created_at))
        });
        let mut written = Vec::new();
        let mut bare = Vec::new();
        for task in tasks {
            let goal = self.task_goals.get(&task.id);
            let text = goal.map(|g| g.text.clone()).unwrap_or_default();
            let read_error = goal.and_then(|g| g.read_error.clone());
            let parsed = progress::parse_task_goal(&text);
            let agents: Vec<AgentView> =
                task.agents.iter().filter_map(|n| self.agents.iter().find(|a| &a.name == n)).filter(|a| alive(a)).cloned().collect();
            let entry = (task.id.clone(), self.task_label(task), parsed, read_error, agents);
            if entry.3.is_some() || entry.2.written() { written.push(entry) } else { bare.push(entry) }
        }
        let any_tasks = !written.is_empty() || !bare.is_empty();
        for (id, title, parsed, err, agents) in written {
            let rows = progress::goal_rows(&parsed.items);
            body = body.child(self.card(format!("task:{id}"), title, self.signoff(&id), rows, agents, None, Some((id, parsed, err)), cx));
        }
        if !bare.is_empty() {
            let n = bare.len();
            let label = if n == 1 { "1 task has no goal yet".to_string() } else { format!("{n} tasks have no goal yet") };
            body = body.child(self.fold_head("bare", label, String::new(), self.bare_open, cx, |p| p.bare_open = !p.bare_open));
            if self.bare_open {
                for (id, title, parsed, err, agents) in bare {
                    body = body.child(self.card(format!("task:{id}"), title, self.signoff(&id), Vec::new(), agents, None, Some((id, parsed, err)), cx));
                }
            }
        }
        let projects = progress::project_progress(&self.goals, &self.agents);
        let todos = progress::todo_projects(&self.goals.todos);
        let sessions = progress::wb_shown(&self.goals.workbuddy);
        let other_error = self.goals.todos_error.clone().or_else(|| self.goals.workbuddy_error.clone());
        let others = projects.len() + todos.len() + sessions.len();
        if !any_tasks && others == 0 && other_error.is_none() {
            body = body.child(page::note("No tasks yet.", cx));
        }
        if others > 0 || other_error.is_some() {
            let parts: Vec<String> = [("Project lists", projects.len()), ("To-dos", todos.len()), ("WorkBuddy", sessions.len())]
                .into_iter()
                .filter(|(_, n)| *n > 0)
                .map(|(l, n)| format!("{l} {n}"))
                .collect();
            body = body.child(self.fold_head("others", "Other Lists".into(), parts.join("   "), self.others, cx, |p| p.others = !p.others));
        }
        if self.others {
            if !projects.is_empty() {
                body = body.child(page::section("Project Lists (GOALS.md)", cx));
            }
            for p in projects {
                let rows = progress::goal_rows(&p.list.items);
                body = body.child(self.card(p.dir.clone(), p.list.title.clone(), None, rows, p.agents.clone(), None, None, cx));
            }
            if !todos.is_empty() || self.goals.todos_error.is_some() {
                body = body.child(page::section("To-dos", cx));
                if let Some(e) = self.goals.todos_error.clone() {
                    body = body.child(page::error(e));
                }
                for t in todos {
                    let sub = format!(
                        "{} open{}",
                        t.rows.len(),
                        t.next_due.as_deref().map(|d| format!("  next due {}", progress::short_date(d))).unwrap_or_default()
                    );
                    body = body.child(self.card(format!("todo:{}", t.project), t.project.clone(), Some(sub), t.rows.clone(), Vec::new(), Some((t.done, t.total)), None, cx));
                }
            }
            if !sessions.is_empty() || self.goals.workbuddy_error.is_some() {
                body = body.child(page::section("WorkBuddy", cx));
                if let Some(e) = self.goals.workbuddy_error.clone() {
                    body = body.child(page::error(e));
                }
                let now_ms = bca::agent::now_secs() as i64 * 1000;
                for s in sessions {
                    let status = match s.status.as_str() {
                        "planning" => "Planning",
                        "working" => "In progress",
                        "completed" => "Ended",
                        other => other,
                    };
                    let mins = (now_ms - s.updated_at).max(0) / 60_000;
                    let when = if mins < 60 { format!("{mins} min ago") } else if mins < 60 * 24 { format!("{} h ago", mins / 60) } else { format!("{} days ago", mins / 1440) };
                    let sub = format!("{status}  {when}{}", if s.tasks.is_empty() { "  not split into tasks yet" } else { "" });
                    let title = if s.title.is_empty() { "(Untitled)".to_string() } else { s.title.clone() };
                    let rows = progress::wb_rows(&s.tasks, s.status == "completed");
                    body = body.child(self.card(s.id.clone(), title, Some(sub), rows, Vec::new(), None, None, cx));
                }
            }
        }
        body
    }
}
