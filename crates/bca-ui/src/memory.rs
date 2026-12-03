//! Memory: project memory through Hindsight (`bca::hindsight`). One switch: on, BC Agents runs its own server on this
//! computer; an address points it at the user's own instead. Agents started or resumed afterwards get it.

use crate::page::{self, Look, PageEvent};
use bca::hindsight::{self, Progress, Settings};
use bca_app_core::AppCore;
use bca_app_core::hindsight::Health;
use gpui::{AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A start that shows no progress for this long is reported as stuck, with a Retry.
const STALL: Duration = Duration::from_secs(5 * 60);

pub struct MemoryPage {
    core: Arc<AppCore>,
    settings: Settings,
    server: Entity<InputState>,
    server_pending: Option<String>,
    health: Option<Health>,
    /// Starting or stopping the built-in server.
    busy: bool,
    error: Option<SharedString>,
    /// `uv` was not found, so the built-in server cannot start.
    needs_uv: bool,
    /// Where the built-in server is in its start, while memory uses it.
    progress: Option<Progress>,
    /// When the start last moved (more downloaded, more logged), to tell a slow start from a stuck one.
    moved: (Instant, Option<Progress>),
}

impl EventEmitter<PageEvent> for MemoryPage {}

impl MemoryPage {
    pub fn new(core: Arc<AppCore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = hindsight::load(&core.cfg.home);
        let server = cx.new(|cx| InputState::new(window, cx).placeholder("Empty: the built-in server"));
        // The server's health every three seconds while the page is open and memory is on.
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                let settings = page.update(cx, |p, _| p.settings.clone());
                let health = match settings.server_url().filter(|_| settings.enabled) {
                    Some(url) => Some(cx.background_executor().spawn(async move { bca_app_core::hindsight::health(&url) }).await),
                    None => None,
                };
                let home = page.update(cx, |p, _| p.core.cfg.home.clone());
                let progress = match settings.port.filter(|_| settings.builtin()) {
                    Some(port) => Some(cx.background_executor().spawn(async move { hindsight::builtin_progress(&home, port) }).await),
                    None => None,
                };
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    // A change saved while the request was out is checked on the next round.
                    if p.settings == settings {
                        p.health = health;
                        if progress != p.moved.1 {
                            p.moved = (Instant::now(), progress.clone());
                        }
                        p.progress = progress;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
        .detach();
        let pending = settings.server.clone().unwrap_or_default();
        MemoryPage {
            core,
            settings,
            server,
            server_pending: Some(pending),
            health: None,
            busy: false,
            error: None,
            needs_uv: false,
            progress: None,
            moved: (Instant::now(), None),
        }
    }

    /// Saves `settings`, then starts or stops the built-in server to match, off the UI thread.
    fn apply(&mut self, settings: Settings, cx: &mut Context<Self>) {
        let home = self.core.cfg.home.clone();
        let was_builtin = self.settings.builtin();
        if let Err(e) = hindsight::save(&home, &settings) {
            self.error = Some(e.into());
            cx.notify();
            return;
        }
        self.settings = hindsight::load(&home);
        let now_builtin = self.settings.builtin();
        self.health = None;
        self.error = None;
        self.needs_uv = false;
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if was_builtin && !now_builtin {
                        hindsight::stop_builtin(&home);
                    }
                    let started = hindsight::ensure_builtin(&home);
                    (started, hindsight::load(&home))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                let (started, settings) = result;
                // The first start picks the port: take the saved setting that holds it.
                p.settings = settings;
                if let Err(e) = started {
                    p.needs_uv = e.contains("uv");
                    p.error = Some(e.into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stops what is left of the built-in server and starts it again.
    fn retry(&mut self, cx: &mut Context<Self>) {
        let home = self.core.cfg.home.clone();
        self.error = None;
        self.progress = None;
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move {
                    hindsight::stop_builtin(&home);
                    hindsight::ensure_builtin(&home)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                p.moved = (Instant::now(), None);
                if let Err(e) = started {
                    p.needs_uv = e.contains("uv");
                    p.error = Some(e.into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the built-in server's start went wrong (stopped, not running, or stuck), so Retry is offered.
    fn needs_retry(&self) -> bool {
        if !self.settings.builtin() || self.busy || self.needs_uv {
            return false;
        }
        match &self.progress {
            Some(Progress::Stopped { .. } | Progress::Idle) => true,
            Some(Progress::Downloading { .. } | Progress::Starting { .. }) => self.moved.0.elapsed() > STALL,
            _ => false,
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.settings.enabled;
        self.apply(Settings { enabled, ..self.settings.clone() }, cx);
    }

    fn save_server(&mut self, cx: &mut Context<Self>) {
        let server = self.server.read(cx).value().trim().to_string();
        self.apply(Settings { server: Some(server), ..self.settings.clone() }, cx);
        self.server_pending = Some(self.settings.server.clone().unwrap_or_default());
    }

    /// The status line and whether the dot is lit.
    fn status(&self) -> (SharedString, bool) {
        if !self.settings.enabled {
            return ("Off. Agents start without project memory.".into(), false);
        }
        if self.busy {
            return ("Applying…".into(), false);
        }
        let builtin = self.settings.builtin();
        match (&self.health, builtin) {
            (Some(Health::Ready), true) => ("On. The built-in server is running on this computer.".into(), true),
            (Some(Health::Ready), false) => (format!("On. Connected to {}", self.settings.server_url().unwrap_or_default()).into(), true),
            (_, true) if self.error.is_none() => match &self.progress {
                Some(Progress::Ready) => ("On. The built-in server is running on this computer.".into(), true),
                Some(Progress::Downloading { .. } | Progress::Starting { .. }) if self.moved.0.elapsed() > STALL => {
                    ("No progress for 5 minutes. Check the internet connection, then Retry.".into(), false)
                }
                Some(Progress::Downloading { bytes }) => (
                    format!("Downloading Hindsight: {} MB so far ({} the first time).", bytes / 1_000_000, hindsight::FIRST_DOWNLOAD).into(),
                    false,
                ),
                Some(Progress::Starting { models_downloading: true, percent, .. }) => (
                    match percent {
                        Some(p) => format!("Downloading the search models: {p}%"),
                        None => "Downloading the search models…".to_string(),
                    }
                    .into(),
                    false,
                ),
                Some(Progress::Starting { .. }) => ("Loading the search models…".into(), false),
                Some(Progress::Stopped { reason }) => (format!("The memory server stopped: {reason}").into(), false),
                Some(Progress::Idle) => ("The memory server is not running.".into(), false),
                None => ("Starting the memory server…".into(), false),
            },
            (Some(Health::NotReady(code)), false) => {
                (format!("{} answered {code}: it is starting, its database is down, or it is not Hindsight.", self.settings.server_url().unwrap_or_default()).into(), false)
            }
            (Some(Health::Unreachable(e)), false) => (format!("No answer from {}: {e}", self.settings.server_url().unwrap_or_default()).into(), false),
            _ => ("Checking…".into(), false),
        }
    }

    fn main_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let enabled = self.settings.enabled;
        let (label, lit) = self.status();
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(10.))
                .child(div().size(px(9.)).rounded_full().bg(if lit { theme.primary } else { theme.muted_foreground }))
                .child(v_flex().flex_1().min_w_0().child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Project Memory")).child(page::note(label, cx)))
                .child(page::button(
                    "memory-toggle",
                    if enabled { "Turn Off" } else { "Turn On" },
                    if enabled { Look::Plain } else { Look::Primary },
                    !self.busy,
                    cx,
                    cx.listener(|p, _, _, cx| p.toggle(cx)),
                )),
        );
        // How far the built-in server's start is, while it starts.
        let starting = self.settings.builtin() && !self.busy && !matches!(self.health, Some(Health::Ready));
        if let Some(fraction) = self.progress.as_ref().filter(|_| starting).filter(|p| !matches!(p, Progress::Ready)).and_then(Progress::fraction) {
            card = card.child(
                h_flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .h(px(6.))
                            .rounded(px(3.))
                            .bg(theme.border)
                            .child(div().h_full().rounded(px(3.)).bg(theme.primary).w(gpui::relative(fraction.clamp(0.0, 1.0)))),
                    )
                    .child(page::note(format!("{}%", (fraction * 100.0).round() as u32), cx)),
            );
        }
        if self.needs_retry() {
            card = card.child(h_flex().child(page::button("memory-retry", "Retry", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.retry(cx)))));
        }
        if self.needs_uv {
            card = card
                .child(page::note("The built-in server runs through uv. Install it in a terminal, then turn memory off and on again:", cx))
                .child(div().p(px(8.)).rounded(px(6.)).bg(theme.background).border_1().border_color(theme.border).text_size(px(12.)).child(hindsight::UV_INSTALL))
                .child(h_flex().child(page::button("memory-copy-uv", "Copy Command", Look::Plain, true, cx, |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(hindsight::UV_INSTALL.to_string()));
                })));
        }
        card.child(page::note(
            "Claude Code, Codex and opencode get the memory of the project they start in, as an MCP server named hindsight. \
             Worktrees of one repository share its memory. Applies to agents started or resumed after a change.",
            cx,
        ))
        .child(page::note(
            "The built-in server keeps memories on this computer and uses about 2 GB of RAM while memory is on; its first start downloads about 2.5 GB. It stores memories as searchable text; no API key is needed.",
            cx,
        ))
        .into_any_element()
    }

    fn server_card(&self, cx: &mut Context<Self>) -> AnyElement {
        page::card(cx)
            .child(page::field("Server", Input::new(&self.server), cx))
            .child(
                h_flex()
                    .pl(px(130.))
                    .gap(px(10.))
                    .child(page::button("memory-save", "Save", Look::Plain, !self.busy, cx, cx.listener(|p, _, _, cx| p.save_server(cx))))
                    .child(page::note("Leave empty to use the built-in server.", cx)),
            )
            .child(page::note("Point BC Agents at a Hindsight server you run yourself, for example one shared by your machines.", cx))
            .into_any_element()
    }
}

impl Render for MemoryPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(server) = self.server_pending.take() {
            self.server.update(cx, |st, cx| st.set_value(server, window, cx));
        }
        let mut body = page::frame("memory", "Memory", Some("Long-term memory per project, shared by every agent that works in it.".into()), cx);
        if let Some(e) = self.error.clone().filter(|_| !self.needs_uv) {
            body = body.child(page::error(e));
        }
        body.child(self.main_card(cx)).child(page::section("Your Own Server (optional)", cx)).child(self.server_card(cx))
    }
}
