//! What the workspace's own pages (file preview, Progress, Bots, Remote Access) share: the events they send back to
//! the workspace and the Apple-style pieces they are drawn from (page frame, cards, buttons, notes).

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::{ActiveTheme, Icon, h_flex, v_flex};

/// What a page asks the workspace to do.
pub enum PageEvent {
    /// Open this conversation in its tab (it may have just been started).
    OpenAgent(String),
    /// Show this file in a file tab.
    OpenFile(String),
    /// The sidebar changed (a conversation started or a bot joined).
    Refresh,
    /// Something to tell the user in the workspace's error line.
    Error(String),
    /// Close the page with this key (it is done: the first-run guide after Start or Skip).
    Close(&'static str),
    /// Open the New Goal sheet (the Goals page's button).
    NewGoal,
    /// Show the Automations page (a built-in bot's schedule is edited there).
    OpenAutomations,
    /// Open the Start Lead sheet (the Leads page's button).
    StartLead,
    /// Show this conversation's Changes tab.
    OpenChanges(String),
}

pub const WARNING: u32 = 0xc2410c;

/// A scrolling page with a large title, as the macOS settings panes look.
pub fn frame(id: &'static str, title: impl Into<SharedString>, subtitle: Option<SharedString>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    v_flex()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .px(px(32.))
        .py(px(24.))
        .gap(px(14.))
        .child(
            v_flex()
                .gap(px(2.))
                .child(div().text_size(px(22.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title.into()))
                .when_some(subtitle, |c, s| c.child(div().text_color(theme.muted_foreground).child(s))),
        )
}

/// A rounded group box.
pub fn card(cx: &App) -> gpui::Div {
    let theme = cx.theme();
    v_flex().w_full().max_w(px(760.)).p(px(14.)).gap(px(8.)).rounded(px(10.)).bg(theme.muted).border_1().border_color(theme.border)
}

/// A small section heading above cards.
pub fn section(label: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .pt(px(8.))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(label.into())
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Primary,
    Plain,
    Danger,
}

/// A push button: BC green for the main action, outlined otherwise.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    enabled: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let (bg, fg, border): (Hsla, Hsla, Hsla) = match look {
        Look::Primary => (theme.primary, theme.primary_foreground, theme.primary),
        Look::Plain => (theme.background, theme.foreground, theme.input),
        Look::Danger => (theme.background, rgb(WARNING).into(), theme.input),
    };
    let hover = if look == Look::Primary { theme.primary_hover } else { theme.list_hover };
    div()
        .id(id.into())
        .px(px(12.))
        .h(px(26.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .when(look == Look::Primary, |b| b.font_weight(gpui::FontWeight::MEDIUM))
        .when(enabled, |b| b.hover(move |s| s.bg(hover)).on_click(on_click))
        .when(!enabled, |b| b.opacity(0.45))
        .child(label.into())
        .into_any_element()
}

/// A choice chip (agent kinds and the like).
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id.into())
        .px(px(10.))
        .h(px(24.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(if on { theme.primary } else { theme.input })
        .bg(if on { theme.primary.opacity(0.1) } else { theme.background })
        .text_size(px(12.))
        .child(label.into())
        .on_click(on_click)
        .into_any_element()
}

/// Muted explanatory text.
pub fn note(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div().text_size(px(12.)).text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

/// An error line.
pub fn error(text: impl Into<SharedString>) -> AnyElement {
    div().text_size(px(12.)).text_color(rgb(WARNING)).child(text.into()).into_any_element()
}

/// An icon from the bundled set (`icons/<name>.svg`).
pub fn icon(name: &str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// A label and a value on one line.
pub fn field(label: impl Into<SharedString>, value: impl IntoElement, cx: &App) -> AnyElement {
    h_flex()
        .gap(px(10.))
        .child(div().w(px(120.)).flex_none().text_color(cx.theme().muted_foreground).child(label.into()))
        .child(div().flex_1().min_w_0().child(value))
        .into_any_element()
}

/// The installed agent CLIs as (kind, name), for the role and bot pickers.
pub fn installed_agents(found: &[bca::clis::Found]) -> Vec<(String, String)> {
    found.iter().filter(|a| a.path.is_some() && a.kind != "terminal").map(|a| (a.kind.clone(), a.name.clone())).collect()
}
