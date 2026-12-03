//! Goals: the New Goal sheet (⌘⇧N / Ctrl+Shift+G) and the Goals page. A goal is split by a planning conversation
//! into sub-goals; the page shows the plan for review (edit, reorder, drop, merge), then each sub-goal's progress,
//! session, branch, turns and check, with the run's and each sub-goal's actions. See `bca::goals` and docs/GOALS.md.

use crate::page::{self, Look, PageEvent};
use bca_app_core::AppCore;
use bca_app_core::goalruns::{self, Action, NewGoal, Run, RunState, SubGoal, SubState};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Window, div, prelude::*, px, rgb,
};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::{ActiveTheme, Icon, IconName, WindowExt, h_flex, v_flex};
use std::sync::Arc;
use std::time::Duration;

pub const KEY: &str = "page:goals";

// ---- New Goal --------------------------------------------------------------------------------------------------------

pub enum NewGoalEvent {
    /// The goal was recorded and its planning starts: show it.
    Created(String),
    Cancelled,
}

const AGENTS: [(&str, &str); 2] = [("claude", "Claude Code"), ("codex", "Codex")];

pub struct NewGoalSheet {
    core: Arc<AppCore>,
    /// (path, name) of the known projects; the first is picked unless the user picks another.
    projects: Vec<(String, String)>,
    project: usize,
    goal: Entity<TextareaState>,
    budget: Entity<InputState>,
    agent: usize,
    parallel: u32,
    no_review: bool,
    busy: bool,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<NewGoalEvent> for NewGoalSheet {}

impl Focusable for NewGoalSheet {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl NewGoalSheet {
    pub fn new(core: Arc<AppCore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let goal = cx.new(|cx| TextareaState::new(window, cx).rows(5).placeholder("What should be true when this is done?"));
        goal.update(cx, |g, cx| g.focus(window, cx));
        let budget = cx.new(|cx| InputState::new(window, cx).placeholder("No limit"));
        let read = core.clone();
        cx.spawn(async move |this, cx| {
            let projects = cx
                .background_executor()
                .spawn(async move {
                    let Ok(s) = read.project_sections(&[]) else { return Vec::new() };
                    let mut out: Vec<(String, String)> = Vec::new();
                    for row in [s.starred, s.frequent, s.recent, s.all].concat() {
                        if !out.iter().any(|(p, _)| *p == row.path) {
                            out.push((row.path, row.name));
                        }
                    }
                    out
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.projects.extend(projects);
                cx.notify();
            });
        })
        .detach();
        NewGoalSheet { core, projects: Vec::new(), project: 0, goal, budget, agent: 0, parallel: 2, no_review: false, busy: false, error: None, focus: cx.focus_handle() }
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

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let goal = self.goal.read(cx).value().trim().to_string();
        let Some((project, _)) = self.projects.get(self.project).cloned() else {
            self.error = Some("Pick a project first.".into());
            cx.notify();
            return;
        };
        if goal.is_empty() {
            self.error = Some("Describe the goal first.".into());
            cx.notify();
            return;
        }
        let budget_text = self.budget.read(cx).value().trim().to_string();
        let Ok(budget_turns) = (if budget_text.is_empty() { Ok(0) } else { budget_text.parse::<u32>() }) else {
            self.error = Some("The daily budget is a number of turns.".into());
            cx.notify();
            return;
        };
        let new = NewGoal { goal, project: project.into(), agent: AGENTS[self.agent].0.into(), parallel: self.parallel, budget_turns, review: !self.no_review };
        self.busy = true;
        self.error = None;
        let cfg = self.core.cfg.clone();
        cx.spawn(async move |this, cx| {
            let made = cx.background_executor().spawn(async move { goalruns::create(&cfg, &new) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |sheet, cx| {
                sheet.busy = false;
                match made {
                    Ok(id) => cx.emit(NewGoalEvent::Created(id)),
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

fn label(text: &'static str) -> gpui::Div {
    div().pt(px(6.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).child(text)
}

impl Render for NewGoalSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut projects = v_flex().id("goal-projects").max_h(px(150.)).overflow_y_scroll().p(px(4.)).gap(px(1.)).rounded(px(8.)).bg(theme.muted);
        for (i, (path, name)) in self.projects.iter().enumerate() {
            let on = i == self.project;
            projects = projects.child(
                h_flex()
                    .id(("goal-project", i))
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
                .id("goal-choose-folder")
                .px(px(10.))
                .h(px(26.))
                .gap(px(8.))
                .text_color(theme.primary)
                .child(Icon::new(IconName::Plus).size(px(13.)))
                .child("Choose Another Folder…")
                .on_click(cx.listener(|s, _, _, cx| s.choose_folder(cx))),
        );
        let mut agents = h_flex().gap(px(6.));
        for (i, (_, name)) in AGENTS.iter().enumerate() {
            agents = agents.child(page::chip(("goal-agent", i), *name, i == self.agent, cx, cx.listener(move |s, _, _, cx| {
                s.agent = i;
                cx.notify();
            })));
        }
        let mut parallel = h_flex().gap(px(6.));
        for n in 1..=4u32 {
            parallel = parallel.child(page::chip(("goal-parallel", n as usize), n.to_string(), n == self.parallel, cx, cx.listener(move |s, _, _, cx| {
                s.parallel = n;
                cx.notify();
            })));
        }
        let codex_note = (self.agent != 0).then(|| page::note("Codex has no /goal: BC Agents sends the condition as a prompt and decides by each sub-goal's check command.", cx));
        div()
            .id("new-goal-backdrop")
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
                    cx.emit(NewGoalEvent::Cancelled);
                }
            }))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(56.))
            .bg(gpui::black().opacity(0.12))
            .child(
                v_flex()
                    .track_focus(&self.focus)
                    .w(px(560.))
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
                            .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child("New Goal"))
                            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(
                                "A planning conversation splits it into sub-goals; each runs in its own conversation and worktree.",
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
                            .child(label("Agent"))
                            .child(agents)
                            .children(codex_note)
                            .child(label("Sub-goals at once"))
                            .child(parallel)
                            .child(label("Daily budget (sub-goal turns)"))
                            .child(div().w(px(160.)).child(Input::new(&self.budget)))
                            .child(
                                h_flex()
                                    .id("goal-no-review")
                                    .pt(px(6.))
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .size(px(14.))
                                            .rounded(px(3.))
                                            .border_1()
                                            .border_color(if self.no_review { theme.primary } else { theme.input })
                                            .bg(if self.no_review { theme.primary } else { theme.background })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(self.no_review, |b| b.child(Icon::new(IconName::Check).size(px(11.)).text_color(rgb(0xffffff)))),
                                    )
                                    .child("Run without review (start as soon as the plan is written)")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.no_review = !s.no_review;
                                        cx.notify();
                                    })),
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
                            .child(page::button("goal-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|_, _, _, cx| cx.emit(NewGoalEvent::Cancelled))))
                            .child(page::button("goal-start", if self.busy { "Starting…" } else { "Plan Goal" }, Look::Primary, !self.busy, cx, cx.listener(|s, _, _, cx| s.start(cx)))),
                    ),
            )
    }
}

// ---- The Goals page --------------------------------------------------------------------------------------------------

pub struct GoalsPage {
    core: Arc<AppCore>,
    runs: Vec<Run>,
    selected: Option<String>,
    journal: String,
    /// The first sub-goal picked for Merge, waiting for the second.
    merging: Option<String>,
    busy: bool,
    notice: Option<SharedString>,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for GoalsPage {}

impl GoalsPage {
    pub fn new(core: Arc<AppCore>, cx: &mut Context<Self>) -> Self {
        // Read every two seconds while the page is open (state.json files, off the UI thread).
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                let (core, selected) = page.update(cx, |p, _| (p.core.clone(), p.selected.clone()));
                let (runs, journal) = cx
                    .background_executor()
                    .spawn(async move {
                        let runs = goalruns::list(&core.cfg);
                        let id = selected.or_else(|| runs.first().map(|r| r.id.clone()));
                        let journal = id.map(|id| goalruns::journal(&core.cfg, &id)).unwrap_or_default();
                        (runs, journal)
                    })
                    .await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    if p.selected.is_none() {
                        p.selected = runs.first().map(|r| r.id.clone());
                    }
                    p.runs = runs;
                    p.journal = journal;
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        GoalsPage { core, runs: Vec::new(), selected: None, journal: String::new(), merging: None, busy: false, notice: None, error: None }
    }

    /// Shows run `id`.
    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_string());
        self.merging = None;
        cx.notify();
    }

    fn act(&mut self, id: String, action: Action, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let cfg = self.core.cfg.clone();
        cx.spawn(async move |this, cx| {
            let done = cx
                .background_executor()
                .spawn(async move { goalruns::act(&cfg, &id, action).map(|_| goalruns::list(&cfg)) })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match done {
                    Ok(runs) => p.runs = runs,
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_pr(&mut self, id: String, cx: &mut Context<Self>) {
        self.busy = true;
        self.notice = Some("Opening the pull request…".into());
        let cfg = self.core.cfg.clone();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { goalruns::open_pr(&cfg, &id) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match done {
                    Ok(url) => p.notice = Some(format!("Pull request: {url}").into()),
                    Err(e) => {
                        p.notice = None;
                        p.error = Some(e.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn edit(&mut self, run: String, sg: &SubGoal, window: &mut Window, cx: &mut Context<Self>) {
        let title = cx.new(|cx| InputState::new(window, cx).default_value(sg.item.title.clone()));
        let condition = cx.new(|cx| TextareaState::new(window, cx).rows(6).default_value(sg.item.condition.clone()));
        let check = cx.new(|cx| InputState::new(window, cx).default_value(sg.item.check.clone().unwrap_or_default()).placeholder("No check: the goal evaluator alone decides"));
        let (this, id) = (cx.entity().downgrade(), sg.item.id.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            let (title, condition, check, this, run, id) = (title.clone(), condition.clone(), check.clone(), this.clone(), run.clone(), id.clone());
            dialog
                .title(format!("Edit {id}"))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .child(label("Title"))
                        .child(Input::new(&title))
                        .child(label("Condition (what done looks like)"))
                        .child(Textarea::new(&condition))
                        .child(label("Check command (run in the sub-goal's worktree; exit 0 means done)"))
                        .child(Input::new(&check)),
                )
                .button_props(DialogButtonProps::default().ok_text("Save").show_cancel(true))
                .on_ok(move |_, _, cx| {
                    let check = check.read(cx).value().trim().to_string();
                    let action = Action::Edit {
                        id: id.clone(),
                        title: title.read(cx).value().to_string(),
                        condition: condition.read(cx).value().to_string(),
                        check: (!check.is_empty()).then_some(check),
                    };
                    let run = run.clone();
                    let _ = this.update(cx, |p, cx| p.act(run, action, cx));
                    true
                })
        });
    }

    fn run_card(&self, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let on = self.selected.as_deref() == Some(run.id.as_str());
        let id = run.id.clone();
        h_flex()
            .id(SharedString::from(format!("goal-run-{}", run.id)))
            .w_full()
            .max_w(px(760.))
            .px(px(12.))
            .py(px(8.))
            .gap(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(if on { theme.primary } else { theme.border })
            .bg(if on { theme.primary.opacity(0.08) } else { theme.muted })
            .child(page::icon("goal").size(px(15.)).text_color(theme.primary))
            .child(div().flex_1().truncate().font_weight(gpui::FontWeight::MEDIUM).child(run.title.clone()))
            .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(goalruns::summary(run)))
            .on_click(cx.listener(move |p, _, _, cx| p.select(&id, cx)))
            .into_any_element()
    }

    fn run_actions(&self, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let ok = !self.busy;
        let mut buttons: Vec<AnyElement> = Vec::new();
        let mut add = |key: &'static str, text: &'static str, look: Look, action: Action, cx: &mut Context<Self>| {
            let id = run.id.clone();
            buttons.push(page::button(key, text, look, ok, cx, cx.listener(move |p, _, _, cx| p.act(id.clone(), action.clone(), cx))));
        };
        match run.state {
            RunState::Planning => add("goal-replan", "Plan Again", Look::Plain, Action::Replan, cx),
            RunState::Review => {
                add("goal-run", "Run", Look::Primary, Action::Run, cx);
                add("goal-replan", "Plan Again", Look::Plain, Action::Replan, cx);
            }
            RunState::Running => add("goal-pause", "Pause", Look::Plain, Action::Pause, cx),
            RunState::Paused => add("goal-resume", "Resume", Look::Primary, Action::Resume, cx),
            RunState::Stopped | RunState::Finished => {}
        }
        if run.active() {
            add("goal-stop", "Stop", Look::Danger, Action::Stop, cx);
        }
        let mut row = h_flex().gap(px(8.)).flex_wrap().children(buttons);
        if run.state == RunState::Finished && run.pr.is_none() {
            let id = run.id.clone();
            row = row.child(page::button("goal-pr", "Open PR", Look::Primary, ok, cx, cx.listener(move |p, _, _, cx| p.open_pr(id.clone(), cx))));
        }
        if let Some(planner) = run.planner.clone() {
            row = row.child(page::button("goal-planner", "Open Planner", Look::Plain, true, cx, cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenAgent(planner.clone())))));
        }
        row.into_any_element()
    }

    fn subgoal_row(&self, run: &Run, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let sg = &run.subgoals[i];
        let not_started = matches!(sg.state, SubState::Waiting | SubState::Blocked);
        let state_color = match sg.state {
            SubState::Done => theme.primary,
            SubState::Blocked => rgb(page::WARNING).into(),
            SubState::Working | SubState::Starting | SubState::Checking | SubState::Merging => rgb(0x0a84ff).into(),
            _ => theme.muted_foreground,
        };
        let mut detail = v_flex().gap(px(2.)).text_size(px(12.)).child(div().text_color(theme.muted_foreground).child(engine_line(&sg.item.condition, 220)));
        detail = detail.child(div().text_color(theme.muted_foreground).child(match &sg.item.check {
            Some(c) => format!("Check: {c}"),
            None => "No check: trusted evaluator only".to_string(),
        }));
        if let Some(why) = run.cannot_run(sg) {
            detail = detail.child(page::error(why));
        }
        let mut facts = Vec::new();
        if let Some(b) = &sg.branch {
            facts.push(b.clone());
        }
        if sg.turns > 0 {
            facts.push(format!("{} turns", sg.turns));
        }
        if let Some(r) = &sg.check_result {
            facts.push(if r.ok { "check passed".into() } else { "check failed".into() });
        }
        if !sg.item.depends_on.is_empty() {
            facts.push(format!("after {}", sg.item.depends_on.join(", ")));
        }
        if let Some(n) = &sg.note {
            facts.push(n.clone());
        }
        if !facts.is_empty() {
            detail = detail.child(div().text_color(theme.muted_foreground).child(facts.join(" · ")));
        }
        if let Some(f) = &sg.failure {
            detail = detail.child(page::error(engine_line(f, 400)));
        }
        if let Some(r) = sg.check_result.as_ref().filter(|r| !r.ok && !r.tail.is_empty()) {
            detail = detail.child(div().font_family("Menlo").text_size(px(11.)).text_color(theme.muted_foreground).child(r.tail.clone()));
        }
        let mut sessions = h_flex().gap(px(6.)).flex_wrap();
        for (n, name) in sg.sessions.iter().enumerate() {
            let name = name.clone();
            sessions = sessions.child(
                div()
                    .id(SharedString::from(format!("goal-session-{}-{n}", sg.item.id)))
                    .text_size(px(12.))
                    .text_color(theme.primary)
                    .child(name.clone())
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenAgent(name.clone())))),
            );
        }
        let ok = !self.busy;
        let mut buttons = h_flex().gap(px(6.)).flex_wrap();
        let key = |what: &str| SharedString::from(format!("goal-{what}-{}", sg.item.id));
        let sub = sg.item.id.clone();
        let rid = run.id.clone();
        let action_button = |what: &str, text: &'static str, action: Action, cx: &mut Context<Self>| {
            let rid = rid.clone();
            page::button(key(what), text, Look::Plain, ok, cx, cx.listener(move |p, _, _, cx| p.act(rid.clone(), action.clone(), cx)))
        };
        if matches!(sg.state, SubState::Blocked | SubState::Skipped) {
            buttons = buttons.child(action_button("retry", "Retry", Action::Retry { id: sub.clone() }, cx));
        }
        if !matches!(sg.state, SubState::Done | SubState::Skipped) && run.active() {
            buttons = buttons.child(action_button("skip", "Skip", Action::Skip { id: sub.clone() }, cx));
        }
        if sg.state == SubState::Blocked && run.planner.is_some() {
            buttons = buttons.child(action_button("split", "Ask Planner to Split", Action::Split { id: sub.clone() }, cx));
        }
        if not_started && run.active() {
            let (rid2, sg2) = (run.id.clone(), sg.clone());
            buttons = buttons.child(page::button(key("edit"), "Edit…", Look::Plain, ok, cx, cx.listener(move |p, _, window, cx| p.edit(rid2.clone(), &sg2, window, cx))));
            buttons = buttons.child(action_button("up", "Up", Action::Move { id: sub.clone(), by: -1 }, cx));
            buttons = buttons.child(action_button("down", "Down", Action::Move { id: sub.clone(), by: 1 }, cx));
            buttons = buttons.child(action_button("drop", "Drop", Action::Drop { id: sub.clone() }, cx));
            match self.merging.clone() {
                None => {
                    let s = sub.clone();
                    buttons = buttons.child(page::button(key("merge"), "Merge…", Look::Plain, ok, cx, cx.listener(move |p, _, _, cx| {
                        p.merging = Some(s.clone());
                        p.notice = Some(format!("Pick the sub-goal to fold into {s}.").into());
                        cx.notify();
                    })));
                }
                Some(first) if first != sub => {
                    let rid3 = run.id.clone();
                    let other = sub.clone();
                    buttons = buttons.child(page::button(key("merge-into"), "Merge into Picked", Look::Primary, ok, cx, cx.listener(move |p, _, _, cx| {
                        p.merging = None;
                        p.notice = None;
                        p.act(rid3.clone(), Action::Merge { id: first.clone(), other: other.clone() }, cx);
                    })));
                }
                Some(_) => {
                    buttons = buttons.child(page::button(key("merge-cancel"), "Cancel Merge", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                        p.merging = None;
                        p.notice = None;
                        cx.notify();
                    })));
                }
            }
        }
        page::card(cx)
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(div().px(px(6.)).rounded(px(4.)).text_size(px(11.)).text_color(state_color).border_1().border_color(state_color).child(sg.state.label()))
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).child(format!("{} · {}", sg.item.id, sg.item.title)))
                    .child(div().flex_1())
                    .child(sessions),
            )
            .child(detail)
            .child(buttons)
            .into_any_element()
    }
}

fn engine_line(text: &str, max: usize) -> String {
    bca::goals::engine::one_line(text, max)
}

impl Render for GoalsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut body = page::frame("goals", "Goals", Some("One goal, split into sub-goals that each run in their own conversation with /goal.".into()), cx)
            .child(h_flex().child(page::button("goals-new", "New Goal…", Look::Primary, true, cx, cx.listener(|_, _, _, cx| cx.emit(PageEvent::NewGoal)))));
        if self.runs.is_empty() {
            body = body.child(page::note("No goals yet. New Goal describes one; a planning conversation splits it into sub-goals for you to review.", cx));
        }
        for run in &self.runs.clone() {
            body = body.child(self.run_card(run, cx));
        }
        let Some(run) = self.selected.as_ref().and_then(|id| self.runs.iter().find(|r| &r.id == id)).cloned() else { return body };
        body = body.child(page::section(run.title.clone(), cx));
        let mut info = page::card(cx)
            .child(page::field("State", goalruns::summary(&run), cx))
            .child(page::field("Project", run.project.clone(), cx))
            .child(page::field("Agent", format!("{} · {} at once{}", run.agent, run.parallel, if run.budget_turns > 0 { format!(" · {} turns a day ({} today)", run.budget_turns, run.turns_today) } else { String::new() }), cx));
        if let Some(b) = &run.run_branch {
            info = info.child(page::field("Run branch", format!("{b} (from {})", run.base.as_deref().unwrap_or("?")), cx));
        }
        if let Some(c) = &run.check {
            info = info.child(page::field("Final check", match &run.final_check {
                Some(r) => format!("{c} — {}", if r.ok { "passed" } else { "failed" }),
                None => c.clone(),
            }, cx));
        }
        if let Some(pr) = &run.pr {
            info = info.child(page::field("Pull request", pr.clone(), cx));
        }
        info = info.child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(engine_line(&run.goal, 600)));
        for problem in [&run.plan_error, &run.error].into_iter().flatten() {
            info = info.child(page::error(problem.clone()));
        }
        body = body.child(info).child(self.run_actions(&run, cx));
        if run.state == RunState::Planning {
            body = body.child(page::note("The planning conversation is writing plan.json; the plan shows here when it is ready.", cx));
        }
        if run.state == RunState::Review {
            body = body.child(page::note("Review the plan: nothing runs until you press Run. Sub-goals without a check are trusted to the goal evaluator alone, which can be fooled.", cx));
        }
        if let Some(n) = &self.notice {
            body = body.child(page::note(n.clone(), cx));
        }
        if let Some(e) = &self.error {
            body = body.child(page::error(e.clone()));
        }
        for i in 0..run.subgoals.len() {
            body = body.child(self.subgoal_row(&run, i, cx));
        }
        let lines: Vec<&str> = self.journal.lines().collect();
        if !lines.is_empty() {
            let mut journal = page::card(cx).font_family("Menlo").text_size(px(11.));
            for line in &lines[lines.len().saturating_sub(15)..] {
                journal = journal.child(div().child(line.to_string()));
            }
            body = body.child(page::section("Journal", cx)).child(journal);
        }
        body
    }
}

/// The blocked sub-goals for Waiting for You: (run id, label, the session to open).
pub fn waiting(runs: &[Run]) -> Vec<(String, String, Option<String>)> {
    goalruns::blocked(runs).into_iter().map(|(id, title, sg)| (id, format!("{title}: {} is blocked", sg.item.title), sg.agent.or_else(|| sg.sessions.last().cloned()))).collect()
}
