//! Free Memory: conversations that finished a turn and wait on a reply, with the memory each takes, to close one by
//! one or all at once (`bca_app_core::idle`). Every close needs a second click; nothing closes on its own. A closed
//! conversation shows as Exited in the sidebar and reopens by its saved session id when opened again
//! (`reopen_exited`). Reached from the status bar's memory figures, the ⌘P switcher and Go > Free Memory….

use crate::page::{self, Look, PageEvent};
use bca::app_session::Seen;
use bca::memory::format_bytes;
use bca::status::Status;
use bca_app_core::AppCore;
use bca_app_core::idle::{self, Candidate};
use gpui::{Context, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, actions, div, px};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::{Arc, Mutex};
use std::time::Duration;

actions!(bca, [FreeMemory]);

pub const KEY: &str = "page:free-memory";

/// How long a first click stays armed before the button goes back to asking.
const ARMED_FOR: Duration = Duration::from_secs(6);

/// What a button closes: one conversation, or every one offered.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    One(String),
    All,
}

/// A click on `target`'s button. The first arms it with `offered` as it is at that moment; a second click on the same
/// button returns that frozen list to close, so the refresh in between cannot change what the confirmation closes.
/// A click on another button arms that one instead.
fn press(armed: &mut Option<(Target, Vec<Seen>)>, target: Target, offered: Vec<Seen>) -> Option<Vec<Seen>> {
    match armed.take() {
        Some((was, frozen)) if was == target => Some(frozen),
        _ => {
            *armed = (!offered.is_empty()).then_some((target, offered));
            None
        }
    }
}

/// The line after a close: what was closed and freed, and what was left open and why.
fn outcome(closed: &[Candidate], left: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    if !closed.is_empty() {
        let freed: u64 = closed.iter().map(|c| c.bytes).sum();
        let n = closed.len();
        lines.push(format!("Closed {n} conversation{}, about {} freed.", if n == 1 { "" } else { "s" }, format_bytes(freed)));
    }
    lines.extend(left.iter().cloned());
    lines
}

pub struct FreeMemoryPage {
    core: Arc<AppCore>,
    candidates: Option<Vec<Candidate>>,
    armed: Option<(Target, Vec<Seen>)>,
    /// Raised on every arming, so an expiry timer only disarms the arming that started it.
    armed_generation: u64,
    closing: bool,
    report: Vec<String>,
}

impl EventEmitter<PageEvent> for FreeMemoryPage {}

impl FreeMemoryPage {
    pub fn new(core: Arc<AppCore>, cx: &mut Context<Self>) -> Self {
        // Refreshed every five seconds, as the status bar's figures are.
        let reader = core.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let core = reader.clone();
                let found = cx.background_executor().spawn(async move { offered(&core) }).await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    // A close in flight sets its own result when it ends.
                    if !p.closing {
                        p.candidates = Some(found);
                        cx.notify();
                    }
                });
                drop(page);
                cx.background_executor().timer(Duration::from_secs(5)).await;
            }
        })
        .detach();
        FreeMemoryPage { core, candidates: None, armed: None, armed_generation: 0, closing: false, report: Vec::new() }
    }

    fn click(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let candidates = self.candidates.as_deref().unwrap_or_default();
        let offered: Vec<Seen> = candidates
            .iter()
            .filter(|c| matches!(&target, Target::All) || matches!(&target, Target::One(n) if *n == c.seen.name))
            .map(|c| c.seen.clone())
            .collect();
        match press(&mut self.armed, target, offered) {
            Some(frozen) => self.close(frozen, cx),
            None => {
                self.report.clear();
                self.armed_generation += 1;
                let generation = self.armed_generation;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(ARMED_FOR).await;
                    let Some(page) = this.upgrade() else { return };
                    let _ = page.update(cx, |p, cx| {
                        if p.armed_generation == generation && !p.closing {
                            p.armed = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Closes the frozen conversations one at a time, each checked again right before (`idle::close`).
    fn close(&mut self, frozen: Vec<Seen>, cx: &mut Context<Self>) {
        self.closing = true;
        let shown = self.candidates.clone().unwrap_or_default();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let (results, found) = cx
                .background_executor()
                .spawn(async move {
                    let results: Vec<(Seen, Result<(), String>)> =
                        frozen.into_iter().map(|seen| (seen.clone(), idle::close(&seen))).collect();
                    (results, offered(&core))
                })
                .await;
            let Some(page) = this.upgrade() else { return };
            let _ = page.update(cx, |p, cx| {
                let closed: Vec<Candidate> = results
                    .iter()
                    .filter(|(_, r)| r.is_ok())
                    .filter_map(|(seen, _)| shown.iter().find(|c| c.seen.name == seen.name).cloned())
                    .collect();
                let left: Vec<String> = results.into_iter().filter_map(|(_, r)| r.err()).collect();
                p.report = outcome(&closed, &left);
                p.closing = false;
                p.candidates = Some(found);
                cx.emit(PageEvent::Refresh);
                cx.notify();
            });
        })
        .detach();
    }

    fn armed_for(&self, target: &Target) -> bool {
        self.armed.as_ref().is_some_and(|(t, _)| t == target)
    }
}

/// The conversations offered now (blocking: a process walk and the agent list).
fn offered(core: &AppCore) -> Vec<Candidate> {
    idle::candidates(&core.resources_get(), &core.agents_list())
}

impl Render for FreeMemoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let frame = page::frame(
            "free-memory",
            "Free Memory",
            Some(
                "Conversations that finished a turn and are waiting on your reply. Closing one ends its agent to free \
                 its memory; it shows as Exited and opening it reopens exactly that conversation."
                    .into(),
            ),
            cx,
        );
        let Some(candidates) = self.candidates.clone() else {
            return frame.child(page::note("Measuring…", cx));
        };
        let mut frame = frame;
        for line in &self.report {
            frame = frame.child(page::note(line.clone(), cx));
        }
        if candidates.is_empty() {
            return frame.child(page::card(cx).child(page::note(
                "No conversation is waiting on a reply right now. Working conversations and ones waiting for an \
                 approval or an answer are never offered.",
                cx,
            )));
        }
        let total: u64 = candidates.iter().map(|c| c.bytes).sum();
        let all_armed = self.armed_for(&Target::All);
        let all_label = if self.closing {
            "Closing…".to_string()
        } else if all_armed {
            format!("Click again to close {}", self.armed.as_ref().map_or(0, |(_, frozen)| frozen.len()))
        } else {
            format!("Close all idle ({})", format_bytes(total))
        };
        let all = cx.listener(|p, _, _, cx| p.click(Target::All, cx));
        let mut list = v_flex().gap(px(6.));
        for c in &candidates {
            let target = Target::One(c.seen.name.clone());
            let label = if self.armed_for(&target) { "Click again to close" } else { "Close" };
            let click = cx.listener(move |p, _, _, cx| p.click(target.clone(), cx));
            list = list.child(
                h_flex()
                    .gap(px(10.))
                    .child(v_flex().flex_1().min_w_0().child(div().truncate().child(c.title.clone())).child(
                        div().text_size(px(12.)).text_color(muted).child(format!(
                            "{} · {} process{}",
                            c.seen.name,
                            c.processes,
                            if c.processes == 1 { "" } else { "es" }
                        )),
                    ))
                    .child(div().flex_none().child(format_bytes(c.bytes)))
                    .child(page::button(
                        SharedString::from(format!("free-{}", c.seen.name)),
                        label,
                        Look::Danger,
                        !self.closing,
                        cx,
                        click,
                    )),
            );
        }
        frame.child(page::card(cx).child(list)).child(
            h_flex()
                .w_full()
                .max_w(px(760.))
                .gap(px(8.))
                .child(div().flex_1().child(page::note(
                    "Each close is checked again right before: one that started working, asked something or was \
                     opened meanwhile is left open.",
                    cx,
                )))
                .child(page::button("free-all", all_label, Look::Primary, !self.closing, cx, all)),
        )
    }
}

/// Tells the core which conversation the window shows, so a close in flight stops for it
/// (`app_session::set_on_screen`). Cheap when nothing changed; the workspace calls it on every render.
pub fn report_on_screen(name: Option<&str>) {
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_deref() != name {
        *last = name.map(str::to_string);
        bca::app_session::set_on_screen(last.iter().cloned().collect());
    }
}

/// Opening an Exited conversation resumes it first (by its saved session id when it has one), so a conversation
/// closed to free memory comes back where it was.
pub fn reopen_exited(core: &AppCore, name: &str, status: Status) -> Result<(), String> {
    if status != Status::Exited {
        return Ok(());
    }
    core.agent_resume(name).map_err(|e| format!("Could not reopen {name}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(name: &str) -> Seen {
        Seen { name: name.into(), session_id: format!("s-{name}"), rev: 1 }
    }

    #[test]
    fn a_close_needs_a_second_click_on_the_same_button() {
        let mut armed = None;
        assert_eq!(press(&mut armed, Target::One("a".into()), vec![seen("a")]), None, "the first click only arms");
        assert_eq!(press(&mut armed, Target::One("a".into()), vec![seen("a")]), Some(vec![seen("a")]));
        assert_eq!(armed, None, "a close disarms");
        // Another button in between re-arms that one; nothing closes.
        assert_eq!(press(&mut armed, Target::One("a".into()), vec![seen("a")]), None);
        assert_eq!(press(&mut armed, Target::All, vec![seen("a"), seen("b")]), None);
        assert_eq!(press(&mut armed, Target::One("a".into()), vec![seen("a")]), None);
        assert_eq!(armed, Some((Target::One("a".into()), vec![seen("a")])));
    }

    #[test]
    fn close_all_closes_the_list_frozen_at_the_first_click() {
        let mut armed = None;
        assert_eq!(press(&mut armed, Target::All, vec![seen("a"), seen("b")]), None);
        // The offer changed meanwhile (a refresh): the confirmation still closes what was named.
        assert_eq!(press(&mut armed, Target::All, vec![seen("c")]), Some(vec![seen("a"), seen("b")]));
        // Nothing offered: nothing to arm.
        assert_eq!(press(&mut armed, Target::All, Vec::new()), None);
        assert_eq!(armed, None);
    }

    #[test]
    fn the_outcome_names_what_was_freed_and_what_was_left() {
        let c = |name: &str, bytes| Candidate { seen: seen(name), title: name.into(), bytes, processes: 1 };
        let lines = outcome(&[c("a", 300 << 20), c("b", 200 << 20)], &["x changed since it was offered; it was left open".into()]);
        assert_eq!(lines[0], format!("Closed 2 conversations, about {} freed.", format_bytes(500 << 20)));
        assert_eq!(lines[1], "x changed since it was offered; it was left open");
        assert!(outcome(&[], &[]).is_empty());
    }
}
