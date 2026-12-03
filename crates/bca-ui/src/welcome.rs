//! The first-run guide (docs/ONBOARDING.md phase 7, the Tauri app's `onboarding.ts`): one page, opened at start
//! while there are no tasks and the guide was neither finished nor skipped. It shows the agents found on this
//! computer (one is the default; Install and Sign In where needed), the projects found in the usual code folders
//! (the newest ticked), one permission choice, and Start, which starts the default agent in each ticked project and
//! opens the first. Skip saves only that the guide was seen; the permission and the default agent are saved on
//! Start.

use crate::page::{self, Look, PageEvent};
use crate::scanlist::ScanList;
use crate::setupcheck::{self, Action};
use bca::launch::Permissions;
use bca_app_core::AppCore;
use bca_app_core::clis::Report;
use gpui::{Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;
use std::time::Duration;

pub const KEY: &str = "page:welcome";

/// Opened at start only on a fresh home: no tasks yet and the guide not done.
pub fn due(core: &AppCore) -> bool {
    core.tasks_load().is_ok_and(|file| file.tasks.is_empty()) && !core.guide_done_get()
}

/// The agents to pick the default from: the installed ones, without the plain terminal, as (kind, name).
pub fn guide_agents(report: Option<&Report>) -> Vec<(String, String)> {
    report.map(|r| crate::page::installed_agents(&r.agents)).unwrap_or_default()
}

/// The agent the tasks start with: `current` while it is installed, else the first found.
pub fn guide_kind(agents: &[(String, String)], current: &str) -> Option<String> {
    agents.iter().find(|(k, _)| k == current).or(agents.first()).map(|(k, _)| k.clone())
}

/// Why Start cannot go yet, in the order a person fixes it; `None` when it can.
pub fn start_blocker(ticked: usize, agents: usize, report: Option<&Report>) -> Option<&'static str> {
    match report {
        None => Some("Looking for agents…"),
        Some(r) if r.tmux.is_none() => Some("Install tmux first"),
        Some(_) if agents == 0 => Some("Install an agent first"),
        Some(_) if ticked == 0 => Some("Tick a project first"),
        Some(_) => None,
    }
}

const LEAD: &str = "BC Agents runs coding agents in your projects. Start opens the ticked projects with the chosen agent; each agent's own settings decide when it asks you. You can change all of this later.";

pub struct WelcomePage {
    core: Arc<AppCore>,
    report: Option<Report>,
    /// The chosen default agent; `None` until the person picks one (the remembered or first one is shown).
    kind: Option<String>,
    projects: Entity<ScanList>,
    bypass: bool,
    more_open: bool,
    running: Option<Action>,
    busy: bool,
}

impl EventEmitter<PageEvent> for WelcomePage {}

impl WelcomePage {
    pub fn new(core: Arc<AppCore>, cx: &mut Context<Self>) -> Self {
        let projects = cx.new(|cx| ScanList::new(core.clone(), cx));
        cx.observe(&projects, |_, _, cx| cx.notify()).detach();
        // Detection again every three seconds: an install or sign-in finishing in its terminal tab shows here.
        let detect = core.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let core = detect.clone();
                let report = cx.background_executor().spawn(async move { core.clis_report() }).await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    p.report = Some(report);
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
        .detach();
        let bypass = core.permissions_get() == Permissions::Bypass;
        WelcomePage { core, report: None, kind: None, projects, bypass, more_open: false, running: None, busy: false }
    }

    fn remembered_kind(&self) -> String {
        std::fs::read_to_string(self.core.cfg.home.join(crate::newtask::KIND_KEY)).unwrap_or_default().trim().to_string()
    }

    fn chosen(&self) -> Option<String> {
        let current = self.kind.clone().unwrap_or_else(|| self.remembered_kind());
        guide_kind(&guide_agents(self.report.as_ref()), &current)
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        self.running = Some(action.clone());
        setupcheck::run(self.core.clone(), action, cx, |p, _| p.running = None);
    }

    fn skip(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.core.guide_done_set() {
            cx.emit(PageEvent::Error(e));
        }
        cx.emit(PageEvent::Close(KEY));
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let projects = self.projects.read(cx).ticked();
        let agents = guide_agents(self.report.as_ref());
        let Some(kind) = self.chosen() else { return };
        if self.busy || start_blocker(projects.len(), agents.len(), self.report.as_ref()).is_some() {
            return;
        }
        self.busy = true;
        cx.notify();
        let _ = std::fs::write(self.core.cfg.home.join(crate::newtask::KIND_KEY), &kind);
        if let Err(e) = self.core.permissions_set(if self.bypass { Permissions::Bypass } else { Permissions::Own }) {
            cx.emit(PageEvent::Error(e));
        }
        // Off the UI thread: a launch can wait for project memory's server to come up.
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move {
                    let mut first = None;
                    for path in &projects {
                        let changed = core.task_new(path, "", &kind, None, None)?;
                        let _ = core.project_opened(path);
                        first = first.or(changed.agent);
                    }
                    core.guide_done_set()?;
                    Ok::<_, String>(first)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |page, cx| {
                page.busy = false;
                cx.emit(PageEvent::Refresh);
                match started {
                    Ok(first) => {
                        if let Some(agent) = first {
                            cx.emit(PageEvent::OpenAgent(agent));
                        }
                        cx.emit(PageEvent::Close(KEY));
                    }
                    Err(e) => cx.emit(PageEvent::Error(e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn agent_box(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(report) = self.report.as_ref() else { return page::note("Looking…", cx) };
        let agents = guide_agents(Some(report));
        let chosen = self.chosen();
        let mut col = v_flex().gap(px(8.));
        if report.tmux.is_none() {
            col = col.child(page::error("BC Agents needs tmux. Run in Terminal: brew install tmux"));
        }
        let more = setupcheck::install_items(report);
        let links: Vec<(String, String)> = setupcheck::page_only(report).iter().map(|a| (a.name.clone(), a.install_url.clone())).collect();
        if agents.is_empty() {
            col = col
                .child(div().text_color(gpui::rgb(page::WARNING)).child("No agent found. Install one:"))
                .child(setupcheck::rows("welcome-install", &more, self.running.as_ref(), cx, Self::act));
            if !links.is_empty() {
                col = col.child(setupcheck::not_installed_line("welcome-links", &links, cx));
            }
            return col.into_any_element();
        }
        let mut chips = h_flex().gap(px(6.)).flex_wrap();
        for (kind, name) in agents {
            let on = chosen.as_deref() == Some(kind.as_str());
            let pick = cx.listener(move |p, _, _, cx| {
                p.kind = Some(kind.clone());
                cx.notify();
            });
            chips = chips.child(page::chip(SharedString::from(format!("agent-{name}")), name, on, cx, pick));
        }
        col = col.child(chips);
        let sign_in = setupcheck::sign_in_items(report);
        if !sign_in.is_empty() {
            col = col.child(setupcheck::rows("welcome-sign-in", &sign_in, self.running.as_ref(), cx, Self::act));
        }
        if !more.is_empty() || !links.is_empty() {
            let open = self.more_open;
            let toggle = cx.listener(|p, _, _, cx| {
                p.more_open = !p.more_open;
                cx.notify();
            });
            col = col.child(
                div()
                    .id("more-agents")
                    .text_size(px(12.))
                    .text_color(cx.theme().primary)
                    .child(if open { "Hide More Agents" } else { "More Agents…" })
                    .on_click(toggle),
            );
            if open {
                col = col.child(setupcheck::rows("welcome-more", &more, self.running.as_ref(), cx, Self::act));
                if !links.is_empty() {
                    col = col.child(setupcheck::not_installed_line("welcome-links", &links, cx));
                }
            }
        }
        col.into_any_element()
    }
}

impl Render for WelcomePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ticked = self.projects.read(cx).ticked().len();
        let agents = guide_agents(self.report.as_ref()).len();
        let blocker = start_blocker(ticked, agents, self.report.as_ref());
        let theme = cx.theme().clone();
        let this = cx.entity().downgrade();
        let permission = Checkbox::new("no-confirmation")
            .checked(self.bypass)
            .label("No confirmation: agents edit files and run commands without asking")
            .on_click(move |on, _, cx| {
                let _ = this.update(cx, |p, cx| {
                    p.bypass = *on;
                    cx.notify();
                });
            });
        let skip = cx.listener(|p, _, _, cx| p.skip(cx));
        let start = cx.listener(|p, _, _, cx| p.start(cx));
        let agent_box = self.agent_box(cx);
        page::frame("welcome", "Welcome to BC Agents", Some(LEAD.into()), cx)
            .child(page::section("Agent", cx))
            .child(page::card(cx).child(agent_box))
            .child(page::section("Projects", cx))
            .child(page::card(cx).child(self.projects.clone()))
            .child(page::section("Permissions", cx))
            .child(page::card(cx).child(permission))
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(760.))
                    .gap(px(8.))
                    .child(div().flex_1().text_size(px(12.)).text_color(theme.muted_foreground).child(if self.busy { "" } else { blocker.unwrap_or("") }))
                    .child(page::button("welcome-skip", "Skip", Look::Plain, !self.busy, cx, skip))
                    .child(page::button("welcome-start", "Start", Look::Primary, !self.busy && blocker.is_none(), cx, start)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agents(kinds: &[&str]) -> Vec<(String, String)> {
        kinds.iter().map(|k| (k.to_string(), k.to_uppercase())).collect()
    }

    fn report(tmux: bool) -> Report {
        Report {
            agents: Vec::new(),
            tmux: tmux.then(|| "/opt/tmux".into()),
            tmux_bundled: false,
            npm: None,
            shell_read: true,
            node: bca::node_runtime::Status { supported: true, version: None, dir: "/n".into(), agents: Vec::new() },
        }
    }

    #[test]
    fn the_default_agent_is_the_remembered_one_while_installed() {
        assert_eq!(guide_kind(&agents(&["claude", "codex"]), "codex").as_deref(), Some("codex"));
        assert_eq!(guide_kind(&agents(&["claude", "codex"]), "gemini").as_deref(), Some("claude"));
        assert_eq!(guide_kind(&[], "claude"), None);
    }

    #[test]
    fn start_says_why_it_waits_in_the_order_a_person_fixes_it() {
        assert_eq!(start_blocker(1, 1, None), Some("Looking for agents…"));
        assert_eq!(start_blocker(0, 0, Some(&report(false))), Some("Install tmux first"));
        assert_eq!(start_blocker(0, 0, Some(&report(true))), Some("Install an agent first"));
        assert_eq!(start_blocker(0, 2, Some(&report(true))), Some("Tick a project first"));
        assert_eq!(start_blocker(1, 2, Some(&report(true))), None);
    }

    #[test]
    fn the_plain_terminal_is_not_a_default_agent() {
        let mut r = report(true);
        r.agents = bca::clis::detect_with("/nonexistent-bca-path", &[]);
        for a in r.agents.iter_mut().filter(|a| a.kind == "claude" || a.kind == "terminal") {
            a.path = Some(format!("/bin/{}", a.kind));
        }
        let kinds: Vec<String> = guide_agents(Some(&r)).into_iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, ["claude"]);
    }
}
