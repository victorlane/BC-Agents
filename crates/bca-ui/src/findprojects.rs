//! Find Projects: the first-run guide's project scan at any time (`scanlist.rs`). Projects found on this computer
//! that the sidebar does not list yet, to tick and open with an agent; Desktop, Documents and Downloads are looked
//! through on request. Reached from File > Find Projects…, the switcher and the empty sidebar.

use crate::page::{self, Look, PageEvent};
use crate::scanlist::ScanList;
use bca_app_core::AppCore;
use gpui::{AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};
use gpui_component::{ActiveTheme, h_flex};
use std::sync::Arc;

pub const KEY: &str = "page:find-projects";

pub struct FindProjectsPage {
    core: Arc<AppCore>,
    projects: Entity<ScanList>,
    /// Installed agents as (kind, name); `None` until detection answers.
    agents: Option<Vec<(String, String)>>,
    kind: Option<String>,
    busy: bool,
}

impl EventEmitter<PageEvent> for FindProjectsPage {}

impl FindProjectsPage {
    /// `known`: the projects the sidebar already lists.
    pub fn new(core: Arc<AppCore>, known: Vec<String>, cx: &mut Context<Self>) -> Self {
        let projects = cx.new(|cx| ScanList::new(core.clone(), known, cx));
        cx.observe(&projects, |_, _, cx| cx.notify()).detach();
        let detect = core.clone();
        cx.spawn(async move |this, cx| {
            let report = cx.background_executor().spawn(async move { detect.clis_report() }).await;
            let Some(page) = this.upgrade() else { return };
            page.update(cx, |p, cx| {
                let remembered = std::fs::read_to_string(p.core.cfg.home.join(crate::newtask::KIND_KEY)).unwrap_or_default();
                let agents = page::installed_agents(&report.agents);
                p.kind = crate::welcome::guide_kind(&agents, remembered.trim());
                p.agents = Some(agents);
                cx.notify();
            });
        })
        .detach();
        FindProjectsPage { core, projects, agents: None, kind: None, busy: false }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let projects = self.projects.read(cx).ticked();
        let Some(kind) = self.kind.clone() else { return };
        if self.busy || projects.is_empty() {
            return;
        }
        self.busy = true;
        cx.notify();
        let _ = std::fs::write(self.core.cfg.home.join(crate::newtask::KIND_KEY), &kind);
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let started = cx.background_executor().spawn(async move { crate::scanlist::start_projects(&core, &projects, &kind) }).await;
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
}

impl Render for FindProjectsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ticked = self.projects.read(cx).ticked().len();
        let mut chips = h_flex().gap(px(6.)).flex_wrap();
        match &self.agents {
            None => chips = chips.child(page::note("Looking for agents…", cx)),
            Some(agents) if agents.is_empty() => chips = chips.child(page::note("No agent is installed: see the Setup Checklist.", cx)),
            Some(agents) => {
                for (kind, name) in agents.clone() {
                    let on = self.kind.as_deref() == Some(kind.as_str());
                    let pick = cx.listener(move |p, _, _, cx| {
                        p.kind = Some(kind.clone());
                        cx.notify();
                    });
                    chips = chips.child(page::chip(SharedString::from(format!("find-agent-{name}")), name, on, cx, pick));
                }
            }
        }
        let why = if self.busy { None } else { blocker(self.kind.is_some(), ticked) };
        let start = cx.listener(|p, _, _, cx| p.start(cx));
        let label = if ticked > 1 { format!("Open {ticked} Projects") } else { "Open Project".into() };
        page::frame(
            "find-projects",
            "Find Projects",
            Some("Projects on this computer that are not in the sidebar yet. Tick them and open them with an agent.".into()),
            cx,
        )
        .child(page::section("Projects", cx))
        .child(page::card(cx).child(self.projects.clone()))
        .child(page::section("Open With", cx))
        .child(page::card(cx).child(chips))
        .child(
            h_flex()
                .w_full()
                .max_w(px(760.))
                .gap(px(8.))
                .child(div().flex_1().text_size(px(12.)).text_color(cx.theme().muted_foreground).child(why.unwrap_or("")))
                .child(page::button("find-start", label, Look::Primary, why.is_none() && !self.busy, cx, start)),
        )
    }
}

/// Why Open waits; `None` when it can go.
fn blocker(has_agent: bool, ticked: usize) -> Option<&'static str> {
    match (has_agent, ticked) {
        (false, _) => Some("Install an agent first"),
        (true, 0) => Some("Tick a project first"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_waits_for_an_agent_then_a_ticked_project() {
        assert_eq!(blocker(false, 3), Some("Install an agent first"));
        assert_eq!(blocker(true, 0), Some("Tick a project first"));
        assert_eq!(blocker(true, 1), None);
    }
}
