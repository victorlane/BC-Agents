//! The agent cards on Get Started and the Setup Checklist: one card per agent with its logo, name and state. An
//! installed agent's logo is in its brand colour, a missing one's is greyed and the card dimmed; the card's one action
//! is the checklist's Install or Sign In (a terminal tab), or the install page. A ready agent shows a check. On Get
//! Started a click on an installed card makes it the default agent.

use crate::page::{self, Look};
use crate::setupcheck::{self, Action, Item, State};
use bca_app_core::clis::Report;
use gpui::{AnyElement, Context, Hsla, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px, rgb};
use gpui_component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};

const CARD_WIDTH: f32 = 150.;
const LOGO_SIZE: f32 = 30.;

/// One agent's card.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub kind: String,
    pub installed: bool,
    pub item: Item,
}

/// The logo's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Brand(u32),
    /// The theme's text colour: a black mark, or the monogram tile of an installed agent.
    Text,
    Muted,
}

/// The cards, in the agent table's order.
pub fn cards(report: &Report) -> Vec<Card> {
    setupcheck::shown_agents(report)
        .map(|a| Card { kind: a.kind.clone(), installed: a.path.is_some(), item: setupcheck::agent_item(report, a) })
        .collect()
}

fn brand(kind: &str) -> Option<u32> {
    crate::assets::AGENT_LOGOS.iter().find(|(k, _, _)| *k == kind).map(|(_, hex, _)| *hex)
}

/// Full colour when installed, grey when not.
pub fn tint(kind: &str, installed: bool) -> Tint {
    match brand(kind) {
        _ if !installed => Tint::Muted,
        Some(hex) if hex != 0 => Tint::Brand(hex),
        _ => Tint::Text,
    }
}

fn color(tint: Tint, cx: &gpui::App) -> Hsla {
    match tint {
        Tint::Brand(hex) => rgb(hex).into(),
        Tint::Text => cx.theme().foreground,
        Tint::Muted => cx.theme().muted_foreground,
    }
}

/// A small mark for an agent wherever it is listed (conversation rows, pickers): its logo in its brand colour, or a
/// tile with the initial of `label` for an agent without one (Codex, Terminal, a custom command).
pub fn mark(kind: &str, label: &str, size: f32, cx: &gpui::App) -> AnyElement {
    let fg = color(tint(kind, true), cx);
    if brand(kind).is_some() {
        return Icon::empty().path(crate::assets::agent_logo(kind)).with_size(px(size)).text_color(fg).flex_none().into_any_element();
    }
    let initial: String = label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px((size * 0.25).round()))
        .bg(cx.theme().muted)
        .text_size(px((size * 0.62).round()))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(initial)
        .into_any_element()
}

/// The agent's mark, or a tile with its initial when there is none.
fn logo(card: &Card, cx: &gpui::App) -> AnyElement {
    let fg = color(tint(&card.kind, card.installed), cx);
    if brand(&card.kind).is_some() {
        return Icon::empty().path(crate::assets::agent_logo(&card.kind)).with_size(px(LOGO_SIZE)).text_color(fg).into_any_element();
    }
    let initial: String = card.item.label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    div()
        .size(px(LOGO_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(cx.theme().muted)
        .border_1()
        .border_color(cx.theme().border)
        .text_color(fg)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(initial)
        .into_any_element()
}

/// The cards in a wrapping grid. `running` is the action under way (every button greys out); `act` runs a click.
/// With `pick`, a click on an installed card calls it with the agent id, and `chosen` is outlined.
pub fn grid<T: 'static>(
    id: &'static str,
    cards: &[Card],
    running: Option<&Action>,
    pick: Option<(Option<&str>, fn(&mut T, String, &mut Context<T>))>,
    cx: &mut Context<T>,
    act: fn(&mut T, Action, &mut gpui::Window, &mut Context<T>),
) -> AnyElement {
    let theme = cx.theme().clone();
    let mut row = h_flex().gap(px(10.)).flex_wrap().items_start();
    for (i, card) in cards.iter().enumerate() {
        let chosen = pick.is_some_and(|(chosen, _)| chosen == Some(card.kind.as_str()));
        let item = &card.item;
        let detail = if running.is_some_and(|r| item.action.as_ref() == Some(r)) { "Working…".to_string() } else { item.detail.clone() };
        let mut button = None;
        if let Some(action) = item.action.clone() {
            let this = cx.entity().downgrade();
            button = Some(page::button((id, i), setupcheck::action_text(action.what), Look::Primary, running.is_none(), cx, move |_, window, cx| {
                let action = action.clone();
                let _ = this.update(cx, |page, cx| act(page, action, window, cx));
            }));
        } else if let Some(url) = item.url.clone() {
            button = Some(page::button((id, i), "Install Page", Look::Plain, true, cx, move |_, _, _| {
                let _ = bca::platform::open_target(&url);
            }));
        }
        let ready = item.state == State::Ready;
        let mut tile = v_flex()
            .id(SharedString::from(format!("{id}-card-{}", card.kind)))
            .relative()
            .w(px(CARD_WIDTH))
            .min_h(px(132.))
            .p(px(12.))
            .gap(px(6.))
            .items_center()
            .rounded(px(10.))
            .border_1()
            .border_color(if chosen { theme.primary } else { theme.border })
            .bg(if chosen { theme.primary.opacity(0.08) } else { theme.background })
            .child(div().opacity(if card.installed { 1. } else { 0.55 }).child(logo(card, cx)))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(if card.installed { theme.foreground } else { theme.muted_foreground })
                    .child(item.label.clone()),
            )
            .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(detail))
            .children(button)
            .when(ready, |t| {
                t.child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .right(px(8.))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.primary)
                        .child(Icon::new(IconName::Check).with_size(px(10.)).text_color(theme.primary_foreground)),
                )
            });
        if let Some((_, on_pick)) = pick.filter(|_| card.installed) {
            let kind = card.kind.clone();
            let this = cx.entity().downgrade();
            tile = tile.cursor_pointer().hover(|s| s.border_color(theme.primary)).on_click(move |_, _, cx| {
                let kind = kind.clone();
                let _ = this.update(cx, |page, cx| on_pick(page, kind, cx));
            });
        }
        row = row.child(tile);
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bca::clis::Found;

    fn found(kind: &str, installed: bool) -> Found {
        Found {
            kind: kind.into(),
            name: kind.to_uppercase(),
            path: installed.then(|| format!("/bin/{kind}")),
            install_url: format!("https://example.invalid/{kind}"),
            install_command: Some("curl x | bash".into()),
            login_command: None,
            signed_in: None,
            source: "built-in".into(),
            hooks: "none".into(),
            extra: false,
        }
    }

    #[test]
    fn installed_agents_are_in_colour_and_missing_ones_grey() {
        assert_eq!(tint("claude", true), Tint::Brand(0xd97757));
        assert_eq!(tint("claude", false), Tint::Muted);
        assert_eq!(tint("kimi", true), Tint::Text, "a black mark follows the theme's text colour");
        assert_eq!(tint("codex", true), Tint::Text, "the monogram tile of an installed agent");
        assert_eq!(tint("codex", false), Tint::Muted);
    }

    #[test]
    fn a_card_per_shown_agent_with_its_state_and_action() {
        let report = Report {
            agents: vec![found("claude", true), found("gemini", false), found("terminal", true)],
            tmux: Some("/opt/tmux".into()),
            tmux_bundled: true,
            npm: Some("/usr/local/bin/npm".into()),
            shell_read: true,
            node: bca::node_runtime::Status { supported: true, version: None, dir: "/n".into(), agents: Vec::new() },
        };
        let cards = cards(&report);
        let summary: Vec<(&str, bool, State)> = cards.iter().map(|c| (c.kind.as_str(), c.installed, c.item.state)).collect();
        assert_eq!(summary, [("claude", true, State::Ready), ("gemini", false, State::Missing)]);
        assert_eq!(cards[1].item.action.as_ref().map(|a| a.what), Some(setupcheck::Do::Install));
    }
}
