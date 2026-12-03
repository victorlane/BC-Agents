//! Leads: the Start Lead sheet and the Leads page. A Lead is an agent on a long goal that plans, starts workers,
//! reviews and merges their work for days, restarted by BC Agents in shifts. The page shows its goal, milestones,
//! workers, journal, budget and next check-in, its requests for approval, and a box to talk to it. See `bca::lead`
//! and docs/LEAD.md. Every read and action runs off the UI thread.

use crate::page::{self, Look, PageEvent};
use bca_app_core::AppCore;
use bca_app_core::leads::{self, Action, ItemStatus, Lead, LeadState, NewLead, Phase, Rules, SourceRef};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Window, div, prelude::*, px, rgb,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use std::sync::Arc;
use std::time::Duration;

pub const KEY: &str = "page:leads";

// ---- Start Lead --------------------------------------------------------------------------------------------------------

pub enum StartLeadEvent {
    Started(String),
    Cancelled,
}

const AGENTS: [(&str, &str); 2] = [("claude", "Claude Code"), ("codex", "Codex")];

pub struct StartLeadSheet {
    core: Arc<AppCore>,
    projects: Vec<(String, String)>,
    project: usize,
    goal: Entity<TextareaState>,
    /// Task source names; `source` None is a free-text goal.
    sources: Vec<String>,
    source: Option<usize>,
    item: Entity<InputState>,
    milestone: Entity<InputState>,
    agent: usize,
    /// Joined machines, shown as coming: a Lead runs on this computer for now.
    machines: Vec<String>,
    workers: u32,
    budget: Entity<InputState>,
    deadline: Entity<InputState>,
    busy: bool,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<StartLeadEvent> for StartLeadSheet {}

impl Focusable for StartLeadSheet {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl StartLeadSheet {
    pub fn new(core: Arc<AppCore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let goal = cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("What should be true when the Lead is done? (Or pick a task source below.)"));
        let item = cx.new(|cx| InputState::new(window, cx).placeholder("Item id (optional)"));
        let milestone = cx.new(|cx| InputState::new(window, cx).placeholder("Milestone (optional)"));
        let budget = cx.new(|cx| InputState::new(window, cx).placeholder("No limit"));
        let deadline = cx.new(|cx| InputState::new(window, cx).placeholder("None (2027-01-31 or 14d)"));
        let read = core.clone();
        cx.spawn(async move |this, cx| {
            let (projects, sources, machines) = cx
                .background_executor()
                .spawn(async move {
                    let mut projects: Vec<(String, String)> = Vec::new();
                    if let Ok(s) = read.project_sections(&[]) {
                        for row in [s.starred, s.frequent, s.recent, s.all].concat() {
                            if !projects.iter().any(|(p, _)| *p == row.path) {
                                projects.push((row.path, row.name));
                            }
                        }
                    }
                    let sources = bca::tasksource::load(&read.cfg.home).map(|f| f.sources.into_iter().map(|s| s.name).collect()).unwrap_or_default();
                    let machines = read.remote_macs_load().unwrap_or_default().into_iter().map(|m| m.name).collect();
                    (projects, sources, machines)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.projects.extend(projects);
                sheet.sources = sources;
                sheet.machines = machines;
                cx.notify();
            });
        })
        .detach();
        StartLeadSheet {
            core,
            projects: Vec::new(),
            project: 0,
            goal,
            sources: Vec::new(),
            source: None,
            item,
            milestone,
            agent: 0,
            machines: Vec::new(),
            workers: 2,
            budget,
            deadline,
            busy: false,
            error: None,
            focus: cx.focus_handle(),
        }
    }

    /// Puts the cursor in the goal (call once the sheet is drawn).
    pub fn focus_goal(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.goal.update(cx, |g, cx| g.focus(window, cx));
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose Folder".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                let path = bca::platform::simplify(path).to_string_lossy().into_owned();
                let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
                sheet.projects.insert(0, (path, name));
                sheet.project = 0;
                cx.notify();
            });
        })
        .detach();
    }

    fn fail(&mut self, text: &str, cx: &mut Context<Self>) {
        self.error = Some(text.to_string().into());
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some((project, _)) = self.projects.get(self.project).cloned() else { return self.fail("Pick a project first.", cx) };
        let text = |state: &Entity<InputState>, cx: &Context<Self>| state.read(cx).value().trim().to_string();
        let source = self.source.and_then(|i| self.sources.get(i)).map(|name| {
            let (item, milestone) = (text(&self.item, cx), text(&self.milestone, cx));
            SourceRef { name: name.clone(), item: (!item.is_empty()).then_some(item), milestone: (!milestone.is_empty()).then_some(milestone) }
        });
        let mut goal = self.goal.read(cx).value().trim().to_string();
        if goal.is_empty()
            && let Some(s) = &source
        {
            goal = match (&s.item, &s.milestone) {
                (Some(item), _) => format!("Finish item {item} of {}", s.name),
                (None, Some(m)) => format!("Finish milestone {m} of {}", s.name),
                (None, None) => format!("Work through the open items of {}", s.name),
            };
        }
        if goal.is_empty() {
            return self.fail("Describe the goal, or pick a task source.", cx);
        }
        let budget_text = text(&self.budget, cx);
        let Ok(daily_turns) = (if budget_text.is_empty() { Ok(0) } else { budget_text.parse::<u32>() }) else {
            return self.fail("The daily budget is a number of turns (the Lead's and its workers' together).", cx);
        };
        let deadline_text = text(&self.deadline, cx);
        let deadline = if deadline_text.is_empty() {
            None
        } else {
            match bca::lead::cli::deadline(&deadline_text, bca::agent::now_secs()) {
                Ok(d) => Some(d),
                Err(e) => return self.fail(&e, cx),
            }
        };
        let rules = Rules { max_workers: self.workers, daily_turns, deadline, ..Rules::default() };
        let new = NewLead { goal, project: project.into(), agent: AGENTS[self.agent].0.into(), machine: "local".into(), source, rules };
        self.busy = true;
        self.error = None;
        let cfg = self.core.cfg.clone();
        cx.spawn(async move |this, cx| {
            let made = cx.background_executor().spawn(async move { leads::create(&cfg, &new) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.busy = false;
                match made {
                    Ok(id) => cx.emit(StartLeadEvent::Started(id)),
                    Err(e) => sheet.fail(&e, cx),
                }
            });
        })
        .detach();
    }
}

fn label(text: &'static str) -> gpui::Div {
    div().pt(px(6.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child(text)
}

impl Render for StartLeadSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut projects = v_flex().id("lead-projects").max_h(px(130.)).overflow_y_scroll().p(px(4.)).gap(px(1.)).rounded(px(8.)).bg(theme.muted);
        for (i, (path, name)) in self.projects.iter().enumerate() {
            let on = i == self.project;
            projects = projects.child(
                h_flex()
                    .id(("lead-project", i))
                    .px(px(10.))
                    .h(px(26.))
                    .gap(px(8.))
                    .rounded(px(6.))
                    .when(on, |r| r.bg(theme.primary).text_color(theme.primary_foreground))
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).child(name.clone()))
                    .child(div().flex_1().truncate().text_size(px(11.)).opacity(0.7).child(path.clone()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.project = i;
                        cx.notify();
                    })),
            );
        }
        projects = projects.child(
            h_flex()
                .id("lead-choose-folder")
                .px(px(10.))
                .h(px(26.))
                .gap(px(8.))
                .text_color(theme.primary)
                .child(Icon::new(IconName::Plus).size(px(13.)))
                .child("Choose Another Folder…")
                .on_click(cx.listener(|s, _, _, cx| s.choose_folder(cx))),
        );
        let mut sources = h_flex().gap(px(6.)).flex_wrap().child(page::chip("lead-source-none", "Free-text goal", self.source.is_none(), cx, cx.listener(|s, _, _, cx| {
            s.source = None;
            cx.notify();
        })));
        for (i, name) in self.sources.iter().enumerate() {
            sources = sources.child(page::chip(("lead-source", i), name.clone(), self.source == Some(i), cx, cx.listener(move |s, _, _, cx| {
                s.source = Some(i);
                cx.notify();
            })));
        }
        let mut agents = h_flex().gap(px(6.));
        for (i, (_, name)) in AGENTS.iter().enumerate() {
            agents = agents.child(page::chip(("lead-agent", i), *name, i == self.agent, cx, cx.listener(move |s, _, _, cx| {
                s.agent = i;
                cx.notify();
            })));
        }
        let mut machines = h_flex().gap(px(6.)).flex_wrap().child(page::chip("lead-machine-here", "This computer", true, cx, |_, _, _| {}));
        for (i, name) in self.machines.iter().enumerate() {
            machines = machines.child(div().opacity(0.45).child(page::chip(("lead-machine", i), format!("{name} (coming)"), false, cx, |_, _, _| {})));
        }
        let mut workers = h_flex().gap(px(6.));
        for n in 1..=4u32 {
            workers = workers.child(page::chip(("lead-workers", n as usize), n.to_string(), n == self.workers, cx, cx.listener(move |s, _, _, cx| {
                s.workers = n;
                cx.notify();
            })));
        }
        div()
            .id("start-lead-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|sheet, _, window, cx| {
                if !sheet.focus.contains_focused(window, cx) {
                    window.focus(&sheet.focus, cx);
                }
            }))
            .capture_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(StartLeadEvent::Cancelled);
                }
            }))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(40.))
            .bg(gpui::black().opacity(0.12))
            .child(
                v_flex()
                    .id("start-lead-sheet")
                    .track_focus(&self.focus)
                    .w(px(580.))
                    .max_h(px(720.))
                    .overflow_y_scroll()
                    .rounded(px(12.))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .child(
                        v_flex()
                            .px(px(20.))
                            .pt(px(18.))
                            .pb(px(6.))
                            .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child("Start Lead"))
                            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(
                                "A Lead plans, starts workers, reviews and merges their work, and keeps going for days. Merging into main, closing tasks and spending past the budget wait for you.",
                            )),
                    )
                    .child(
                        v_flex()
                            .px(px(20.))
                            .py(px(10.))
                            .gap(px(6.))
                            .child(label("Project"))
                            .child(projects)
                            .child(label("Goal"))
                            .child(Textarea::new(&self.goal))
                            .child(label("Or work from a task source"))
                            .child(sources)
                            .when(self.source.is_some(), |c| {
                                c.child(h_flex().gap(px(8.)).child(div().flex_1().child(Input::new(&self.item))).child(div().flex_1().child(Input::new(&self.milestone))))
                            })
                            .child(label("Agent (the Lead and its workers)"))
                            .child(agents)
                            .child(label("Runs on"))
                            .child(machines)
                            .when(!self.machines.is_empty(), |c| c.child(page::note("A Lead on another machine is coming; for now it runs on this computer.", cx)))
                            .child(label("Workers at once"))
                            .child(workers)
                            .child(
                                h_flex()
                                    .gap(px(12.))
                                    .child(v_flex().flex_1().gap(px(4.)).child(label("Daily budget (turns, with the workers')")).child(Input::new(&self.budget)))
                                    .child(v_flex().flex_1().gap(px(4.)).child(label("Deadline")).child(Input::new(&self.deadline))),
                            ),
                    )
                    .when_some(self.error.clone(), |c, e| c.child(div().px(px(20.)).pb(px(6.)).child(page::error(e))))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.))
                            .px(px(20.))
                            .py(px(12.))
                            .bg(theme.muted)
                            .border_t_1()
                            .border_color(theme.border)
                            .child(page::button("lead-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|_, _, _, cx| cx.emit(StartLeadEvent::Cancelled))))
                            .child(page::button("lead-start", if self.busy { "Starting…" } else { "Start Lead" }, Look::Primary, !self.busy, cx, cx.listener(|s, _, _, cx| s.start(cx)))),
                    ),
            )
    }
}

// ---- The Leads page --------------------------------------------------------------------------------------------------

pub struct LeadsPage {
    core: Arc<AppCore>,
    leads: Vec<Lead>,
    selected: Option<String>,
    journal: Vec<String>,
    /// The selected Lead's workers' turns today (for its budget).
    worker_turns: u32,
    say: Entity<InputState>,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for LeadsPage {}

impl LeadsPage {
    pub fn new(core: Arc<AppCore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let say = cx.new(|cx| InputState::new(window, cx).placeholder("Tell the Lead something; it gets it when it can take input"));
        cx.subscribe_in(&say, window, |page: &mut Self, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                page.send(window, cx);
            }
        })
        .detach();
        // Read every two seconds while the page is open (files, off the UI thread).
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                let (core, selected) = page.update(cx, |p, _| (p.core.clone(), p.selected.clone()));
                let (all, journal, worker_turns) = cx
                    .background_executor()
                    .spawn(async move {
                        let all = leads::list(&core.cfg);
                        let lead = selected.and_then(|id| all.iter().find(|l| l.id == id).cloned()).or_else(|| all.first().cloned());
                        let journal = lead.as_ref().map(|l| leads::journal(&core.cfg, &l.id, 15)).unwrap_or_default();
                        let now = bca::agent::now_secs();
                        let worker_turns = lead
                            .and_then(|l| l.goal_run)
                            .and_then(|r| bca::goals::store::load(&core.cfg.home, &r).ok())
                            .filter(|r| r.day == bca::goals::engine::day_of(now))
                            .map_or(0, |r| r.turns_today);
                        (all, journal, worker_turns)
                    })
                    .await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    if p.selected.is_none() {
                        p.selected = all.first().map(|l| l.id.clone());
                    }
                    p.leads = all;
                    p.journal = journal;
                    p.worker_turns = worker_turns;
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        LeadsPage { core, leads: Vec::new(), selected: None, journal: Vec::new(), worker_turns: 0, say, busy: false, error: None }
    }

    /// Shows Lead `id`.
    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_string());
        cx.notify();
    }

    fn act(&mut self, id: String, action: Action, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let cfg = self.core.cfg.clone();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { leads::act(&cfg, &id, action).map(|_| leads::list(&cfg)) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match done {
                    Ok(all) => p.leads = all,
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.say.read(cx).value().trim().to_string();
        let Some(id) = self.selected.clone().filter(|_| !text.is_empty()) else { return };
        self.say.update(cx, |s, cx| s.set_value("", window, cx));
        self.act(id, Action::Tell { text }, cx);
    }

    fn lead_card(&self, lead: &Lead, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let on = self.selected.as_deref() == Some(lead.id.as_str());
        let id = lead.id.clone();
        h_flex()
            .id(SharedString::from(format!("lead-{}", lead.id)))
            .w_full()
            .max_w(px(760.))
            .px(px(12.))
            .py(px(8.))
            .gap(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(if on { theme.primary } else { theme.border })
            .bg(if on { theme.primary.opacity(0.08) } else { theme.muted })
            .child(page::icon("milestone").size(px(15.)).text_color(theme.primary))
            .child(div().flex_1().truncate().font_weight(gpui::FontWeight::MEDIUM).child(lead.title.clone()))
            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(leads::summary(lead)))
            .on_click(cx.listener(move |p, _, _, cx| p.select(&id, cx)))
            .into_any_element()
    }

    fn actions(&self, lead: &Lead, cx: &mut Context<Self>) -> AnyElement {
        let ok = !self.busy;
        let mut row = h_flex().gap(px(8.)).flex_wrap();
        let button = |key: &'static str, text: &'static str, look: Look, action: Action, cx: &mut Context<Self>| {
            let id = lead.id.clone();
            page::button(key, text, look, ok, cx, cx.listener(move |p, _, _, cx| p.act(id.clone(), action.clone(), cx)))
        };
        match lead.state {
            LeadState::Running => row = row.child(button("lead-pause", "Pause", Look::Plain, Action::Pause, cx)),
            LeadState::Paused => row = row.child(button("lead-resume", "Resume", Look::Primary, Action::Resume, cx)),
            _ => {}
        }
        if lead.active() {
            row = row.child(button("lead-stop", "Stop", Look::Danger, Action::Stop { why: String::new() }, cx));
        }
        if let Some(agent) = lead.shift.as_ref().and_then(|s| s.agent.clone()) {
            row = row.child(page::button("lead-open", "Open Lead Conversation", Look::Plain, true, cx, cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenAgent(agent.clone())))));
        }
        let folder = lead.folder.clone();
        row = row.child(page::button("lead-plan-file", "Open plan.md", Look::Plain, true, cx, cx.listener(move |_, _, _, cx| {
            cx.emit(PageEvent::OpenFile(std::path::Path::new(&folder).join("plan.md").to_string_lossy().into_owned()))
        })));
        row.into_any_element()
    }

    fn approvals(&self, lead: &Lead, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending: Vec<_> = lead.pending().cloned().collect();
        if pending.is_empty() {
            return None;
        }
        let mut card = page::card(cx).border_color(rgb(0xff9500));
        for a in pending {
            let (yes, no) = (lead.id.clone(), lead.id.clone());
            let (approve, deny) = (a.id.clone(), a.id.clone());
            card = card.child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .child(div().font_weight(gpui::FontWeight::MEDIUM).child(format!("{}: {}", a.id, capitalized(&a.ask.label()))))
                            .when(!a.why.is_empty(), |c| c.child(page::note(a.why.clone(), cx))),
                    )
                    .child(page::button(SharedString::from(format!("lead-deny-{}", a.id)), "Deny", Look::Plain, !self.busy, cx, cx.listener(move |p, _, _, cx| p.act(no.clone(), Action::Deny { id: deny.clone() }, cx))))
                    .child(page::button(SharedString::from(format!("lead-approve-{}", a.id)), "Approve", Look::Primary, !self.busy, cx, cx.listener(move |p, _, _, cx| p.act(yes.clone(), Action::Approve { id: approve.clone() }, cx)))),
            );
        }
        Some(card.into_any_element())
    }

    fn milestones(&self, lead: &Lead, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut card = page::card(cx);
        if lead.plan.milestones.is_empty() && lead.plan.items.is_empty() {
            return card.child(page::note("No plan yet: the Lead's first shift writes its milestones and work items.", cx)).into_any_element();
        }
        let groups: Vec<(Option<String>, String)> = lead
            .plan
            .milestones
            .iter()
            .map(|m| (Some(m.id.clone()), format!("{} — {}", m.id, m.title)))
            .chain(lead.plan.items.iter().any(|i| i.milestone.is_none()).then(|| (None, "Other work items".to_string())))
            .collect();
        for (id, title) in groups {
            let (done, all) = lead.plan.progress(id.as_deref());
            let share = if all == 0 { 0. } else { done as f32 / all as f32 };
            card = card.child(
                v_flex()
                    .gap(px(4.))
                    .child(h_flex().gap(px(8.)).child(div().flex_1().font_weight(gpui::FontWeight::MEDIUM).child(title)).child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(format!("{done}/{all} done"))))
                    .child(div().h(px(4.)).w_full().rounded_full().bg(theme.border).child(div().h_full().rounded_full().bg(theme.primary).w(gpui::relative(share)))),
            );
            for item in lead.plan.items.iter().filter(|i| i.milestone == id) {
                let color = match item.status {
                    ItemStatus::Done => theme.primary,
                    ItemStatus::Blocked => rgb(page::WARNING).into(),
                    ItemStatus::Working | ItemStatus::Review => rgb(0x0a84ff).into(),
                    _ => theme.muted_foreground,
                };
                let mut facts = vec![item.status.label().to_string()];
                facts.extend(item.owner.clone());
                facts.extend(item.branch.clone());
                card = card.child(
                    h_flex()
                        .pl(px(10.))
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(div().size(px(7.)).rounded_full().bg(color))
                        .child(div().flex_1().truncate().child(format!("{} · {}", item.id, item.title)))
                        .child(div().text_color(theme.muted_foreground).child(facts.join(" · "))),
                );
            }
        }
        card.into_any_element()
    }

    fn workers(&self, lead: &Lead, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut card = page::card(cx);
        if lead.workers.is_empty() {
            return card.child(page::note("No workers yet. The Lead starts them with bca lead spawn.", cx)).into_any_element();
        }
        for (n, w) in lead.workers.iter().enumerate() {
            let mut row = h_flex()
                .gap(px(8.))
                .text_size(px(12.))
                .child(div().w(px(70.)).text_color(if w.active() { rgb(0x0a84ff).into() } else { theme.muted_foreground }).child(w.state.clone()))
                .child(div().flex_1().truncate().font_weight(gpui::FontWeight::MEDIUM).child(w.item.clone()))
                .child(div().text_color(theme.muted_foreground).child(format!("{}{} turns", w.branch.as_ref().map(|b| format!("{b} · ")).unwrap_or_default(), w.turns)));
            if let Some(agent) = w.agent.clone() {
                let changes = agent.clone();
                row = row
                    .child(page::button(SharedString::from(format!("lead-worker-changes-{n}")), "Changes", Look::Plain, true, cx, cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenChanges(changes.clone())))))
                    .child(page::button(SharedString::from(format!("lead-worker-open-{n}")), "Open", Look::Plain, true, cx, cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenAgent(agent.clone())))));
            }
            card = card.child(row);
            if let Some(f) = w.failure.as_ref().filter(|_| w.state == "blocked") {
                card = card.child(page::error(bca::goals::engine::one_line(f, 300)));
            }
        }
        card.into_any_element()
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

impl Render for LeadsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut body = page::frame("leads", "Leads", Some("An agent on a long goal: it plans, starts workers, reviews and merges their work, for days.".into()), cx)
            .child(h_flex().child(page::button("leads-start", "Start Lead…", Look::Primary, true, cx, cx.listener(|_, _, _, cx| cx.emit(PageEvent::StartLead)))));
        if self.leads.is_empty() {
            body = body.child(page::note("No Leads yet. Start Lead gives one a goal (or a task source item or milestone), a project, a budget and a deadline.", cx));
        }
        for lead in &self.leads.clone() {
            body = body.child(self.lead_card(lead, cx));
        }
        let Some(lead) = self.selected.as_ref().and_then(|id| self.leads.iter().find(|l| &l.id == id)).cloned() else { return body };
        body = body.child(page::section(lead.title.clone(), cx));
        let mut info = page::card(cx)
            .child(page::field("State", leads::summary(&lead) + &lead.stop_reason.as_ref().map(|r| format!(" ({r})")).unwrap_or_default(), cx))
            .child(page::field("Project", lead.project.clone(), cx))
            .child(page::field("Agent", format!("{} · at most {} workers at once", lead.agent, lead.rules.max_workers), cx));
        if let Some(s) = &lead.source {
            let what = s.item.as_ref().map(|i| format!(" · item {i}")).or_else(|| s.milestone.as_ref().map(|m| format!(" · milestone {m}"))).unwrap_or_default();
            info = info.child(page::field("Task source", format!("{}{what}", s.name), cx));
        }
        if let Some(b) = &lead.run_branch {
            info = info.child(page::field("Run branch", format!("{b} (from {})", lead.base.as_deref().unwrap_or("?")), cx));
        }
        if let Some(s) = &lead.shift {
            let phase = match s.phase {
                Phase::Starting => "starting",
                Phase::Working => "working",
                Phase::HandingOff => "handing over",
                Phase::Ended => "ended",
            };
            let context = s.context_tokens.map(|t| format!(" · context {}k tokens", t / 1000)).unwrap_or_default();
            info = info.child(page::field("Shift", format!("{} · {phase} · {} turns{context}", s.n, s.turns), cx));
        }
        let spent = lead.spent(self.worker_turns);
        info = info.child(page::field("Budget used", match lead.allowed() {
            Some(allowed) => format!("{spent} of {allowed} turns today (the Lead's and its workers')"),
            None => format!("{spent} turns today; no daily limit"),
        }, cx));
        if let Some(at) = lead.next_wake.filter(|_| lead.active()) {
            info = info.child(page::field("Next check-in", bca::goals::store::rfc3339(at), cx));
        }
        if let Some(d) = lead.rules.deadline {
            info = info.child(page::field("Deadline", bca::goals::store::rfc3339(d), cx));
        }
        info = info.child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(bca::goals::engine::one_line(&lead.goal, 600)));
        if let Some(e) = &lead.error {
            info = info.child(page::error(e.clone()));
        }
        body = body.child(info).child(self.actions(&lead, cx));
        if let Some(e) = &self.error {
            body = body.child(page::error(e.clone()));
        }
        if let Some(approvals) = self.approvals(&lead, cx) {
            body = body.child(page::section("Waiting for You", cx)).child(approvals);
        }
        if lead.active() {
            body = body.child(
                h_flex()
                    .w_full()
                    .max_w(px(760.))
                    .gap(px(8.))
                    .child(div().flex_1().child(Input::new(&self.say)))
                    .child(page::button("lead-say", "Send", Look::Primary, !self.busy, cx, cx.listener(|p, _, window, cx| p.send(window, cx)))),
            );
        }
        body = body.child(page::section("Milestones", cx)).child(self.milestones(&lead, cx));
        body = body.child(page::section("Workers", cx)).child(self.workers(&lead, cx));
        if !self.journal.is_empty() {
            let mut journal = page::card(cx).font_family("Menlo").text_size(px(11.));
            for line in &self.journal {
                journal = journal.child(div().child(line.clone()));
            }
            body = body.child(page::section("Journal", cx)).child(journal);
        }
        body
    }
}

/// The requests that wait for the user, for Waiting for You: (Lead id, label).
pub fn waiting(all: &[Lead]) -> Vec<(String, String)> {
    leads::pending(all).into_iter().map(|(id, title, a)| (id, format!("{title}: {}?", capitalized(&a.ask.label())))).collect()
}
