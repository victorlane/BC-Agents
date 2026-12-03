//! What the Automations and Bots pages share: the schedule-and-triggers text, the permission and limit fields of an
//! editor sheet, the sheet itself, a run's line in a history, and reading the list again whenever the scheduler
//! reports a change.

use crate::page::{self, PageEvent};
use bca::automation::{self, Run, When};
use bca::launch::Permissions;
use bca::status::Status;
use bca_app_core::AppCore;
use bca_app_core::events::Event;
use gpui::{AnyElement, App, Context, Entity, EventEmitter, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;
use std::time::Duration;

/// The forms one When line can take, shown under the field.
pub const WHEN_HINT: &str = "One per line: daily 09:10 · weekdays 08:30 · every 30m · every 2h · cron 0 9 * * 1-5 · \
on source NAME [project] · on ci-failed [project] · on pr-review [project] · on finished [conversation or project] · \
on file PATH · on webhook. Times are this computer's; runs happen while BC Agents is open, and one missed while it \
was closed runs once when it opens.";

/// Each line of `text` as a schedule or trigger.
pub fn parse_whens(text: &str) -> Result<Vec<When>, String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(When::parse).collect()
}

pub fn whens_text(whens: &[When]) -> String {
    whens.iter().map(When::to_string).collect::<Vec<_>>().join("\n")
}

/// The permission flags, the runs at once and the daily cap of an automation or a bot being edited.
pub struct Limits {
    pub permissions: Option<Permissions>,
    pub max_running: Entity<InputState>,
    pub daily_cap: Entity<InputState>,
}

impl Limits {
    pub fn new<T>(permissions: Option<Permissions>, max_running: u32, daily_cap: u32, window: &mut Window, cx: &mut Context<T>) -> Self {
        Limits {
            permissions,
            max_running: cx.new(|cx| InputState::new(window, cx).default_value(max_running.to_string())),
            daily_cap: cx.new(|cx| InputState::new(window, cx).default_value(daily_cap.to_string())),
        }
    }

    /// (runs at once, daily cap) as typed.
    pub fn numbers(&self, cx: &App) -> Result<(u32, u32), String> {
        let read = |input: &Entity<InputState>, what: &str| input.read(cx).value().trim().parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| format!("{what} is a number of at least 1"));
        Ok((read(&self.max_running, "Runs at once")?, read(&self.daily_cap, "The daily cap")?))
    }
}

/// The Permissions and Limits rows; `set` is called with the chosen permission flags.
pub fn limits_rows<T: 'static>(limits: &Limits, key: &str, cx: &mut Context<T>, set: impl Fn(&mut T, Option<Permissions>) + Clone + 'static) -> Vec<AnyElement> {
    let choices = [("App setting", None), ("Ask first", Some(Permissions::Own)), ("Skip approvals", Some(Permissions::Bypass))];
    let mut chips = h_flex().gap(px(6.)).flex_wrap();
    for (label, value) in choices {
        let set = set.clone();
        chips = chips.child(page::chip(SharedString::from(format!("{key}-perm-{label}")), label, limits.permissions == value, cx, cx.listener(move |t, _, _, cx| {
            set(t, value);
            cx.notify();
        })));
    }
    vec![
        page::field("Permissions", chips, cx),
        page::field(
            "Limits",
            h_flex()
                .gap(px(8.))
                .child(div().w(px(56.)).child(Input::new(&limits.max_running)))
                .child(page::note("at once,", cx))
                .child(div().w(px(56.)).child(Input::new(&limits.daily_cap)))
                .child(page::note("runs a day at most", cx)),
            cx,
        ),
    ]
}

/// A multi-line field.
pub fn textarea<T>(rows: usize, text: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<T>) -> Entity<TextareaState> {
    let text = text.to_string();
    cx.new(|cx| TextareaState::new(window, cx).rows(rows).placeholder(placeholder).default_value(text))
}

pub fn area(state: &Entity<TextareaState>) -> AnyElement {
    Textarea::new(state).into_any_element()
}

/// An editor sheet over the page: modal, so clicks never reach the page behind it.
pub fn sheet(id: &'static str, title: impl Into<SharedString>, body: AnyElement, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(28.))
        .bg(gpui::black().opacity(0.12))
        .child(
            v_flex()
                .id(SharedString::from(format!("{id}-body")))
                .w(px(720.))
                .max_h(px(640.))
                .overflow_y_scroll()
                .p(px(18.))
                .gap(px(10.))
                .rounded(px(12.))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().text_size(px(17.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title.into()))
                .child(body),
        )
        .into_any_element()
}

/// A run's line in a history: when, what it did, what its conversation does now; a click on one that started or
/// was sent to a conversation here opens it.
pub fn run_row<T: EventEmitter<PageEvent>>(run: &Run, state: Option<Status>, cx: &mut Context<T>) -> AnyElement {
    let line = format!("{}  ·  {}", automation::result_line(run, state), run.why);
    let local = run.machine.is_none().then(|| run.outcome.agent().map(str::to_string)).flatten().filter(|_| state.is_some());
    let theme = cx.theme().clone();
    let row = div().id(SharedString::from(format!("run-{}", run.id))).text_size(px(12.)).child(line);
    match local {
        Some(agent) => row.text_color(theme.link).cursor_pointer().on_click(cx.listener(move |_, _, _, cx| cx.emit(PageEvent::OpenAgent(agent.clone())))).into_any_element(),
        None => row.text_color(theme.muted_foreground).into_any_element(),
    }
}

/// Reads again with `reload` whenever the scheduler reports a change, and every 20 seconds for the next runs and
/// the conversations' states. Stops with the page.
pub fn follow<T: 'static>(core: &Arc<AppCore>, cx: &mut Context<T>, reload: fn(&mut T, &mut Context<T>)) {
    let events = core.subscribe();
    cx.spawn(async move |this, cx| {
        let mut waited = Duration::ZERO;
        loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            waited += Duration::from_millis(500);
            let changed = events.try_iter().any(|e| matches!(e, Event::Automations));
            if !changed && waited < Duration::from_secs(20) {
                continue;
            }
            waited = Duration::ZERO;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |page, cx| reload(page, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_lines_read_one_per_line_and_write_back() {
        let whens = parse_whens("daily 09:10\n\n  every 2h \non ci-failed").unwrap();
        assert_eq!(whens_text(&whens), "daily 09:10\nevery 2h\non ci-failed");
        assert!(parse_whens("daily 9").is_err());
        assert!(parse_whens("").unwrap().is_empty());
    }
}
