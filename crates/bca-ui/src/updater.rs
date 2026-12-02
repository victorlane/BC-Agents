//! The update chip in the status bar and Settings → Check for Updates… (the logic is `bca_app_core::update`).

use bca_app_core::update::{self, Available};
use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};
use gpui_component::{ActiveTheme, Sizable, button::{Button, ButtonVariants}, h_flex};

#[derive(Clone)]
enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Available),
    Installing(String),
    Failed(SharedString),
}

pub struct Updater {
    state: State,
}

impl Updater {
    pub fn new() -> Self {
        Updater { state: State::Idle }
    }

    /// The launch check found a release (`Event::UpdateAvailable`).
    pub fn offer(&mut self, available: Available, cx: &mut Context<Self>) {
        self.state = State::Available(available);
        cx.notify();
    }

    /// Settings → Check for Updates…: ask the feed now and say what came back.
    pub fn check_now(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Checking | State::Installing(_)) {
            return;
        }
        self.state = State::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { update::check() }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |u, cx| {
                u.state = match result {
                    Ok(Some(a)) => State::Available(a),
                    Ok(None) => State::UpToDate,
                    Err(e) => State::Failed(e.into()),
                };
                cx.notify();
            });
            // "Up to date" and errors fade after a while.
            cx.background_executor().timer(std::time::Duration::from_secs(8)).await;
            this.update(cx, |u, cx| {
                if matches!(u.state, State::UpToDate | State::Failed(_)) {
                    u.state = State::Idle;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        let State::Available(available) = self.state.clone() else { return };
        self.state = State::Installing(available.version.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { update::download(&available).and_then(|path| update::install(&path)) })
                .await;
            match result {
                // The installer (Windows) or the new bundle (macOS) takes over; agents keep running meanwhile.
                Ok(()) => {
                    let _ = cx.update(|cx| cx.quit());
                }
                Err(e) => {
                    let Some(this) = this.upgrade() else { return };
                    this.update(cx, |u, cx| {
                        u.state = State::Failed(e.into());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

impl Render for Updater {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let note = |text: String| div().text_color(theme.muted_foreground).child(text);
        match &self.state {
            State::Idle => div(),
            State::Checking => div().child(note("Checking for updates…".into())),
            State::UpToDate => div().child(note(format!("BC Agents {} is up to date", update::CURRENT))),
            State::Installing(v) => div().child(note(format!("Installing {v}…"))),
            State::Failed(e) => div().text_color(theme.danger).child(format!("Update failed: {e}")),
            State::Available(a) => div().child(
                h_flex()
                    .gap(px(6.))
                    .child(div().size(px(6.)).rounded_full().bg(theme.primary))
                    .child(format!("BC Agents {} is available", a.version))
                    .child(
                        Button::new("install-update")
                            .primary()
                            .xsmall()
                            .label("Restart to Update")
                            .on_click(cx.listener(|u, _, _, cx| u.install(cx))),
                    ),
            ),
        }
    }
}
