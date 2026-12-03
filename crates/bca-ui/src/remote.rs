//! Remote Access (the Tauri app's `remote.ts` host settings and the saved computers of `remotecontrol.ts`): turn
//! the bundled `bca-remote` service on or off, set its relay and token, start at login, pair a device (QR code and
//! address), approve or revoke devices; and the computers this one has paired with. The protocol is the
//! component's own and unchanged.

use crate::page::{self, Look, PageEvent};
use bca_app_core::AppCore;
use bca_app_core::remote::{Pair, RemoteMac, Status};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;
use std::time::Duration;

enum Action {
    Toggle,
    Start,
    Configure(String, String),
    Autostart(bool),
    Pair,
    Approve(String),
    Deny(String),
    Revoke(String),
}

pub struct RemotePage {
    core: Arc<AppCore>,
    status: Option<Status>,
    relay: Entity<InputState>,
    token: Entity<InputState>,
    relay_loaded: bool,
    relay_pending: Option<String>,
    pairing: Option<(Pair, Arc<gpui::Image>)>,
    expired: bool,
    macs: Vec<RemoteMac>,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for RemotePage {}

impl RemotePage {
    pub fn new(core: Arc<AppCore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let relay = cx.new(|cx| InputState::new(window, cx).placeholder("https://…"));
        let token = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Required the first time"));
        // The service's state, every two seconds while the page is open (as the popover did).
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                let (core, busy) = page.update(cx, |p, _| (p.core.clone(), p.busy));
                if !busy {
                    let read = cx.background_executor().spawn(async move { (core.remote_status(), core.remote_macs_load()) }).await;
                    let Some(page) = this.upgrade() else { return };
                    page.update(cx, |p, cx| {
                        if p.busy {
                            return;
                        }
                        match read.0 {
                            Ok(s) => p.set_status(s, cx),
                            Err(e) => p.error = Some(e.into()),
                        }
                        match read.1 {
                            Ok(m) => p.macs = m,
                            Err(e) => p.error = Some(e.into()),
                        }
                        p.check_expiry();
                        cx.notify();
                    });
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        RemotePage {
            core,
            status: None,
            relay,
            token,
            relay_loaded: false,
            relay_pending: None,
            pairing: None,
            expired: false,
            macs: Vec::new(),
            busy: false,
            error: None,
        }
    }

    fn set_status(&mut self, s: Status, cx: &mut Context<Self>) {
        if !s.active() {
            self.pairing = None;
        }
        if !self.relay_loaded {
            self.relay_loaded = true;
            // Filled in on the next render, which has the window the input needs.
            self.relay_pending = s.relay.clone();
        }
        self.status = Some(s);
        cx.notify();
    }

    fn check_expiry(&mut self) {
        let now = bca::agent::now_secs() as f64;
        if self.pairing.as_ref().is_some_and(|(p, _)| p.expires <= now) {
            self.pairing = None;
            self.expired = true;
        }
    }

    fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let core = self.core.clone();
        let active = self.status.as_ref().is_some_and(Status::active);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut pair = None;
                    match action {
                        Action::Toggle if active => core.remote_stop().map(|_| ()),
                        Action::Toggle | Action::Start => core.remote_start().map(|_| ()),
                        Action::Configure(relay, token) => core.remote_configure(&relay, &token),
                        Action::Autostart(on) => core.remote_autostart(on).map(|_| ()),
                        Action::Pair => core.remote_pair().map(|p| pair = Some(p)),
                        Action::Approve(id) => core.remote_approve(&id),
                        Action::Deny(id) => core.remote_deny(&id),
                        Action::Revoke(id) => core.remote_revoke(&id),
                    }?;
                    Ok::<_, String>((pair, core.remote_status()?))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match result {
                    Ok((pair, status)) => {
                        if let Some(pair) = pair {
                            let image = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, pair.svg.clone().into_bytes()));
                            p.pairing = Some((pair, image));
                            p.expired = false;
                        }
                        p.set_status(status, cx);
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let relay = self.relay.read(cx).value().trim().to_string();
        let token = self.token.read(cx).value().trim().to_string();
        self.token.update(cx, |t, cx| t.set_value("", window, cx));
        self.pairing = None;
        self.run(Action::Configure(relay, token), cx);
    }

    fn forget(&mut self, relay: String, host: String, cx: &mut Context<Self>) {
        match self.core.remote_macs_forget(&relay, &host) {
            Ok(()) => self.macs.retain(|m| m.relay != relay || m.host != host),
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    fn host_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(s) = self.status.clone() else {
            return page::card(cx).child(page::note("Reading…", cx)).into_any_element();
        };
        let busy = self.busy;
        let active = s.active();
        let online = s.status.as_ref().is_some_and(|st| st.state == "online") && s.running;
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(10.))
                .child(div().size(px(9.)).rounded_full().bg(if online { theme.primary } else { theme.muted_foreground }))
                .child(
                    v_flex()
                        .flex_1()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(if cfg!(windows) { "Remote Access to This PC" } else { "Remote Access to This Mac" }))
                        .child(page::note(s.label(), cx)),
                )
                .child(page::button(
                    "remote-toggle",
                    if active { "Turn Off" } else { "Turn On" },
                    if active { Look::Plain } else { Look::Primary },
                    !busy && s.available,
                    cx,
                    cx.listener(|p, _, _, cx| p.run(Action::Toggle, cx)),
                )),
        );
        if s.running && !(s.managed && s.compatible) {
            card = card.child(page::button(
                "remote-update",
                if s.compatible { "Take Over Background Service" } else { "Update Remote Service" },
                Look::Plain,
                !busy,
                cx,
                cx.listener(|p, _, _, cx| p.run(Action::Start, cx)),
            ));
        }
        let token_hint = if s.relay.is_some() { "Leave empty to keep the current token" } else { "Required the first time" };
        card = card
            .child(page::field("Relay URL", Input::new(&self.relay), cx))
            .child(page::field("Access token", Input::new(&self.token), cx))
            .child(
                h_flex()
                    .pl(px(130.))
                    .gap(px(10.))
                    .child(page::button("remote-save", "Save", Look::Plain, !busy && s.available, cx, cx.listener(|p, _, w, cx| p.save_relay(w, cx))))
                    .child(page::note(token_hint, cx)),
            );
        let can_autostart = !busy && s.running && s.managed;
        let autostart = s.autostart;
        card = card.child(
            h_flex()
                .id("remote-autostart")
                .gap(px(8.))
                .when(!can_autostart, |r| r.opacity(0.45))
                .child(
                    div()
                        .size(px(14.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if autostart { theme.primary } else { theme.input })
                        .bg(if autostart { theme.primary } else { theme.background })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(autostart, |b| {
                            b.child(gpui_component::Icon::new(gpui_component::IconName::Check).size(px(11.)).text_color(theme.primary_foreground))
                        }),
                )
                .child("Start at login")
                .when(can_autostart, |r| r.on_click(cx.listener(move |p, _, _, cx| p.run(Action::Autostart(!autostart), cx)))),
        );
        let can_pair = !busy && s.running && s.relay.is_some() && s.compatible;
        card = card.child(h_flex().gap(px(10.)).child(page::button("remote-pair", "Pair Device", Look::Primary, can_pair, cx, cx.listener(|p, _, _, cx| p.run(Action::Pair, cx)))));
        if self.expired {
            card = card.child(page::note("The pairing code expired. Generate a new one.", cx));
        }
        if let Some((pair, image)) = &self.pairing {
            let url = pair.url.clone();
            card = card.child(
                h_flex()
                    .gap(px(16.))
                    .items_start()
                    .child(div().size(px(168.)).p(px(8.)).rounded(px(8.)).bg(gpui::white()).child(gpui::img(image.clone()).size_full()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(div().p(px(8.)).rounded(px(6.)).bg(theme.background).border_1().border_color(theme.border).text_size(px(12.)).child(url.clone()))
                            .child(page::button("copy-pair", "Copy Address", Look::Plain, true, cx, move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                            }))
                            .child(page::note(
                                "Paste the pairing address into BC Agents on the controlling device, or scan the code with a phone. Approve it here within ten minutes.",
                                cx,
                            )),
                    ),
            );
        }
        if !s.pending.is_empty() {
            card = card.child(page::section("Needs Approval", cx));
            for d in &s.pending {
                let (id, deny_id) = (d.id.clone(), d.id.clone());
                // A tailnet request shows the code the asking device shows: approve only when they match.
                let detail = match (&d.code, &d.login) {
                    (Some(code), Some(login)) => format!("Code {code} · signed in to Tailscale as {login}"),
                    (Some(code), None) => format!("Code {code}"),
                    _ => "Asked with the pairing address".to_string(),
                };
                card = card.child(
                    h_flex()
                        .gap(px(10.))
                        .child(v_flex().flex_1().min_w_0().child(d.name.clone()).child(page::note(detail, cx)))
                        .child(page::button(SharedString::from(format!("deny-{}", d.id)), "Deny", Look::Danger, !busy, cx, cx.listener(move |p, _, _, cx| {
                            p.run(Action::Deny(deny_id.clone()), cx);
                        })))
                        .child(page::button(SharedString::from(format!("approve-{}", d.id)), "Approve", Look::Primary, !busy, cx, cx.listener(move |p, _, _, cx| {
                            p.pairing = None;
                            p.run(Action::Approve(id.clone()), cx);
                        }))),
                );
            }
            card = card.child(page::note("Approve only a device you are holding that shows the same code. Anyone signed in to your Tailscale account can ask.", cx));
        }
        card = card.child(page::section("Authorized Devices", cx));
        if s.devices.is_empty() {
            card = card.child(page::note("No devices yet.", cx));
        }
        for d in &s.devices {
            let id = d.id.clone();
            card = card.child(
                h_flex()
                    .gap(px(10.))
                    .child(div().flex_1().child(d.name.clone()))
                    .when(d.revoked, |r| r.child(page::note("Revoked", cx)))
                    .when(!d.revoked, |r| {
                        r.child(page::button(SharedString::from(format!("revoke-{}", d.id)), "Revoke", Look::Danger, !busy, cx, cx.listener(move |p, _, _, cx| p.run(Action::Revoke(id.clone()), cx))))
                    }),
            );
        }
        card.child(page::note(
            "Authorized devices can control every BC Agents conversation on this computer. Keep BC Agents open and keep the computer awake (cup menu).",
            cx,
        ))
        .into_any_element()
    }

    fn controlled_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut card = page::card(cx);
        if self.macs.is_empty() {
            card = card.child(page::note("No paired computers.", cx));
        }
        for m in &self.macs {
            let (relay, host) = (m.relay.clone(), m.host.clone());
            card = card.child(
                h_flex()
                    .gap(px(10.))
                    .child(v_flex().flex_1().min_w_0().child(div().font_weight(gpui::FontWeight::MEDIUM).child(m.name.clone())).child(page::note(m.relay.clone(), cx)))
                    .child(page::button(SharedString::from(format!("forget-{}", m.host)), "Forget", Look::Danger, true, cx, cx.listener(move |p, _, _, cx| p.forget(relay.clone(), host.clone(), cx)))),
            );
        }
        card.child(page::note(
            "Controlling another computer's conversations needs the encrypted relay channel, which this native build does not include yet; use the classic BC Agents app or the remote web page for that.",
            cx,
        ))
        .into_any_element()
    }
}

impl Render for RemotePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(relay) = self.relay_pending.take() {
            self.relay.update(cx, |st, cx| st.set_value(relay, window, cx));
        }
        let mut body = page::frame("remote", "Remote Access", Some("Control this computer's conversations from a phone or another computer.".into()), cx);
        if let Some(e) = self.error.clone() {
            body = body.child(page::error(e));
        }
        body.child(self.host_card(cx)).child(page::section("Computers This One Controls", cx)).child(self.controlled_card(cx))
    }
}
