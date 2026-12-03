//! Settings (⌘, / Ctrl+,): appearance, how new agents may act, keep awake, closed-lid mode and Computer Use (macOS),
//! and updates.

use crate::keepawake::{self, LidStep};
use crate::page::{self, Look, PageEvent};
use crate::settings::Appearance;
use bca::launch::Permissions;
use bca_app_core::AppCore;
use bca_app_core::power::{Mode, Status};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, prelude::*, px,
};
use gpui_component::h_flex;
use std::sync::Arc;
use std::time::Duration;

pub struct SettingsPage {
    core: Arc<AppCore>,
    updater: Entity<crate::updater::Updater>,
    power: Option<Status>,
    /// A closed-lid change is under way (authorizing waits for the administrator prompt).
    lid_busy: bool,
    /// `bca computer doctor`'s answer (`ready`, `permissions`, `install`, `missing`); `None` while asking.
    computer: Option<&'static str>,
    computer_busy: bool,
}

impl EventEmitter<PageEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(core: Arc<AppCore>, updater: Entity<crate::updater::Updater>, cx: &mut Context<Self>) -> Self {
        // The keep-awake state changes on its own (timers, safety pauses): read it every second while open.
        let watch = core.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let power = watch.power_get().ok();
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    if p.power != power {
                        p.power = power;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
        let mut page = SettingsPage { core, updater, power: None, lid_busy: false, computer: None, computer_busy: false };
        if cfg!(target_os = "macos") {
            page.check_computer(cx);
        }
        page
    }

    fn set_appearance(&mut self, appearance: Appearance, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = crate::settings::apply_appearance(&self.core.cfg.home, appearance, window, cx) {
            cx.emit(PageEvent::Error(e));
        }
        cx.notify();
    }

    fn set_permissions(&mut self, mode: Permissions, cx: &mut Context<Self>) {
        if let Err(e) = self.core.permissions_set(mode) {
            cx.emit(PageEvent::Error(e));
        }
        cx.notify();
    }

    fn power_result(&mut self, result: Result<Status, String>, cx: &mut Context<Self>) {
        match result {
            Ok(status) => self.power = Some(status),
            Err(e) => {
                // A setting may have changed before the error: read back the state.
                self.power = self.core.power_get().ok();
                cx.emit(PageEvent::Error(e));
            }
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        let result = self.core.power_set(mode);
        self.power_result(result, cx);
    }

    fn set_timer(&mut self, minutes: Option<u32>, cx: &mut Context<Self>) {
        let result = self.core.power_timer(minutes);
        self.power_result(result, cx);
    }

    fn change_lid(&mut self, step: LidStep, cx: &mut Context<Self>) {
        self.lid_busy = true;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { keepawake::change_lid(&core, step) }).await;
            let Some(page) = this.upgrade() else { return };
            page.update(cx, |p, cx| {
                p.lid_busy = false;
                p.power_result(result, cx);
            });
        })
        .detach();
    }

    fn check_computer(&mut self, cx: &mut Context<Self>) {
        self.computer = None;
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let state = cx.background_executor().spawn(async move { bca_app_core::setup::computer_status(&core.cfg) }).await;
            let Some(page) = this.upgrade() else { return };
            page.update(cx, |p, cx| {
                p.computer = Some(state);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Installs the helper BC Agents carries when needed and opens its permission window.
    fn set_up_computer(&mut self, cx: &mut Context<Self>) {
        self.computer_busy = true;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { bca_app_core::setup::setup_open(&core.cfg, "computer") }).await;
            let Some(page) = this.upgrade() else { return };
            page.update(cx, |p, cx| {
                p.computer_busy = false;
                if let Err(e) = result {
                    cx.emit(PageEvent::Error(e));
                }
                p.check_computer(cx);
            });
        })
        .detach();
    }

    fn keep_awake(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(status) = self.power.clone() else { return page::note("Reading the keep-awake state…", cx) };
        let mut modes = h_flex().gap(px(6.)).flex_wrap();
        for (mode, label) in keepawake::MODES {
            let click = cx.listener(move |p, _, _, cx| p.set_mode(mode, cx));
            modes = modes.child(page::chip(SharedString::from(format!("mode-{label}")), label, status.mode == mode, cx, click));
        }
        let mut timers = h_flex().gap(px(6.)).flex_wrap();
        for minutes in keepawake::TIMERS {
            let on = status.mode != Mode::Off && status.minutes == minutes;
            let click = cx.listener(move |p, _, _, cx| p.set_timer(minutes, cx));
            let label = keepawake::timer_label(minutes);
            timers = timers.child(page::chip(SharedString::from(format!("timer-{label}")), label, on, cx, click));
        }
        let left = status.until.map(|until| format!("{} left", keepawake::remaining(until, bca_app_core::power::now_millis())));
        page::card(cx)
            .child(modes)
            .child(page::field("For", timers, cx))
            .when_some(left, |c, left| c.child(page::note(left, cx)))
            .child(page::note("Normal sleep, the timer running out, or quitting BC Agents ends it.", cx))
            .into_any_element()
    }

    fn closed_lid(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(status) = self.power.clone() else { return page::note("Reading the lid state…", cx) };
        let step = keepawake::lid_step(&status.lid);
        let click = cx.listener(move |p, _, _, cx| p.change_lid(step, cx));
        let look = if step == LidStep::Disable { Look::Plain } else { Look::Primary };
        let label = if self.lid_busy { "Working…" } else { keepawake::step_label(step) };
        page::card(cx)
            .child(page::field("Now", keepawake::lid_line(&status), cx))
            .when_some(status.lid.error.clone(), |c, e| c.child(page::error(e)))
            .child(h_flex().child(page::button("lid", label, look, !self.lid_busy, cx, click)))
            .when(step == LidStep::Authorize, |c| {
                c.child(page::note("Adds a power permission for two fixed pmset commands and a recovery job; macOS asks for an administrator password.", cx))
            })
            .child(page::note(
                "Pauses at 10% battery or when the Mac runs hot. Quitting BC Agents restores normal lid sleep; if it ever stays off, run sudo pmset -a disablesleep 0 in Terminal.",
                cx,
            ))
            .into_any_element()
    }

    fn computer_use(&self, cx: &mut Context<Self>) -> AnyElement {
        let (line, action) = keepawake::computer_line(self.computer);
        let mut buttons = h_flex().gap(px(8.));
        if let Some(action) = action {
            let click = cx.listener(|p, _, _, cx| p.set_up_computer(cx));
            let label = if self.computer_busy { "Working…" } else { action };
            buttons = buttons.child(page::button("computer-use", label, Look::Primary, !self.computer_busy, cx, click));
        }
        let again = cx.listener(|p, _, _, cx| p.check_computer(cx));
        buttons = buttons.child(page::button("computer-again", "Check Again", Look::Plain, self.computer.is_some(), cx, again));
        page::card(cx)
            .child(page::field("Now", line, cx))
            .child(buttons)
            .child(page::note("You grant the access yourself in System Settings; BC Agents never clicks it for you.", cx))
            .into_any_element()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = crate::settings::load(&self.core.cfg.home).appearance;
        let bypass = self.core.permissions_get() == Permissions::Bypass;
        let look = |id: &'static str, label: &'static str, a: Appearance, cx: &mut Context<Self>| {
            let click = cx.listener(move |p, _, window, cx| p.set_appearance(a, window, cx));
            page::chip(id, label, appearance == a, cx, click)
        };
        let perm = |id: &'static str, label: &'static str, mode: Permissions, on: bool, cx: &mut Context<Self>| {
            let click = cx.listener(move |p, _, _, cx| p.set_permissions(mode, cx));
            page::chip(id, label, on, cx, click)
        };
        let updater = self.updater.clone();
        let mac = cfg!(target_os = "macos");
        let keep_awake = self.keep_awake(cx);
        // macOS through pmset, Windows through the power plan's lid action (`bca_app_core::lid`).
        let closed_lid = (mac || cfg!(windows)).then(|| self.closed_lid(cx));
        let computer_use = mac.then(|| self.computer_use(cx));
        page::frame("settings", "Settings", None, cx)
            .child(page::section("Appearance", cx))
            .child(
                page::card(cx).child(
                    h_flex()
                        .gap(px(6.))
                        .child(look("light", "Light", Appearance::Light, cx))
                        .child(look("dark", "Dark", Appearance::Dark, cx)),
                ),
            )
            .child(page::section("New Agents May", cx))
            .child(
                page::card(cx)
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(perm("own", "Ask as each agent decides", Permissions::Own, !bypass, cx))
                            .child(perm("bypass", "Act without confirmation", Permissions::Bypass, bypass, cx)),
                    )
                    .child(page::note("Applies to agents started from now on; running ones keep how they started.", cx)),
            )
            .child(page::section("Keep Awake", cx))
            .child(keep_awake)
            .when_some(closed_lid, |f, lid| f.child(page::section("Run with the Lid Closed", cx)).child(lid))
            .when_some(computer_use, |f, computer| f.child(page::section("Computer Use", cx)).child(computer))
            .child(page::section("Updates", cx))
            .child(
                page::card(cx)
                    .child(page::field("Version", format!("BC Agents {}", env!("CARGO_PKG_VERSION")), cx))
                    .child(h_flex().gap(px(10.)).child(page::button(
                        "check-updates",
                        "Check for Updates",
                        Look::Plain,
                        true,
                        cx,
                        move |_, _, cx| updater.update(cx, |u, cx| u.check_now(cx)),
                    ))),
            )
    }
}
