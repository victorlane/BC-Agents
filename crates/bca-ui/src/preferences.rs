//! Settings (⌘, / Ctrl+,): appearance, how new agents may act, and updates.

use crate::page::{self, PageEvent};
use crate::settings::Appearance;
use bca::launch::Permissions;
use bca_app_core::AppCore;
use gpui::{Context, Entity, EventEmitter, IntoElement, ParentElement, Render, Styled, Window, px};
use gpui_component::h_flex;
use std::sync::Arc;

pub struct SettingsPage {
    core: Arc<AppCore>,
    updater: Entity<crate::updater::Updater>,
}

impl EventEmitter<PageEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(core: Arc<AppCore>, updater: Entity<crate::updater::Updater>) -> Self {
        SettingsPage { core, updater }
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
            .child(page::section("Updates", cx))
            .child(
                page::card(cx)
                    .child(page::field("Version", format!("BC Agents {}", env!("CARGO_PKG_VERSION")), cx))
                    .child(h_flex().gap(px(10.)).child(page::button(
                        "check-updates",
                        "Check for Updates",
                        page::Look::Plain,
                        true,
                        cx,
                        move |_, _, cx| updater.update(cx, |u, cx| u.check_now(cx)),
                    ))),
            )
    }
}
