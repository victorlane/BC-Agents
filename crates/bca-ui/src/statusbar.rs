//! The status bar under the conversations: agents' usage limits (5-hour and weekly windows), memory, and the
//! keep-awake menu (the web UI's limits bar, memory line and Steamcup cup).

use bca_app_core::limits::{Limits, VendorLimits, Window as LimitWindow};
use bca_app_core::power::{Mode, Status as PowerStatus};
use bca_app_core::resources::Resources;
use gpui::{AnyElement, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px, rgb};
use gpui_component::{ActiveTheme, h_flex};

/// "5h", "wk", "7d"… for a window length.
pub fn window_label(minutes: u64) -> String {
    match minutes {
        0 => "now".into(),
        m if m <= 60 * 5 => format!("{}h", m.div_ceil(60)),
        m if m == 60 * 24 * 7 => "wk".into(),
        m if m % (60 * 24) == 0 => format!("{}d", m / (60 * 24)),
        m => format!("{}h", m / 60),
    }
}

/// Time until `resets_at` (unix seconds), as "3h", "2d6h" or "12m".
pub fn countdown(resets_at: u64, now: u64) -> String {
    let left = resets_at.saturating_sub(now);
    let (d, h, m) = (left / 86_400, (left % 86_400) / 3600, (left % 3600) / 60);
    if d > 0 {
        if h > 0 { format!("{d}d{h}h") } else { format!("{d}d") }
    } else if h > 0 {
        format!("{h}h")
    } else {
        format!("{}m", m.max(1))
    }
}

fn usage_color(percent: f64) -> Hsla {
    match percent {
        p if p >= 90.0 => rgb(0xd70015).into(),
        p if p >= 70.0 => rgb(0xc93400).into(),
        _ => rgb(0x6e6e73).into(),
    }
}

fn vendor(name: &str, dot: u32, limits: &VendorLimits, now: u64) -> AnyElement {
    let mut row = h_flex().gap(px(8.)).child(
        h_flex()
            .gap(px(5.))
            .child(div().size(px(6.)).rounded_full().bg(rgb(dot)))
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child(name.to_string())),
    );
    let mut windows: Vec<&LimitWindow> = limits.windows.iter().collect();
    windows.sort_by_key(|w| w.window_minutes);
    for w in windows {
        row = row.child(
            div()
                .text_color(usage_color(w.used_percent))
                .child(format!("{} {:.0}%", window_label(w.window_minutes), w.used_percent)),
        );
    }
    if let Some(soonest) = limits.windows.iter().filter(|w| w.resets_at > now).map(|w| w.resets_at).min() {
        row = row.child(div().child(format!("resets in {}", countdown(soonest, now))));
    }
    row.into_any_element()
}

fn bytes(n: u64) -> String {
    let mb = n as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{mb:.0} MB") }
}

pub fn power_label(status: &PowerStatus) -> SharedString {
    match status.mode {
        Mode::Off => "Sleep normally".into(),
        Mode::System => "Keeping this computer awake".into(),
        Mode::Display => "Keeping the display on".into(),
    }
}

/// The bar's left and middle parts; the workspace adds the keep-awake button on the right.
pub fn parts(limits: &Limits, resources: Option<&Resources>, now: u64, cx: &gpui::App) -> (AnyElement, AnyElement) {
    let theme = cx.theme();
    let mut left = h_flex().gap(px(18.)).text_color(theme.muted_foreground);
    for (name, dot, l) in [("Claude", 0xd97757, &limits.claude), ("Codex", 0x5560f6, &limits.codex), ("Kimi", 0x1d1d1f, &limits.kimi)] {
        if let Some(l) = l.as_ref().filter(|l| !l.windows.is_empty()) {
            left = left.child(vendor(name, dot, l, now));
        }
    }
    let machine = if cfg!(target_os = "macos") { "Mac" } else { "PC" };
    let middle = match resources {
        Some(r) => {
            let total: u64 = r.agents.iter().map(|a| a.bytes).sum::<u64>() + r.bca.app + r.bca.web + r.bca.tmux;
            h_flex()
                .id("memory-indicator")
                .gap(px(14.))
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Free Memory…").build(window, cx))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::freememory::FreeMemory), cx))
                .child(format!("{} conversations · {}", r.agents.len(), bytes(total)))
                .child(div().text_color(usage_color(r.host_used_percent as f64)).child(format!("{machine} {}%", r.host_used_percent)))
                .into_any_element()
        }
        None => div().into_any_element(),
    };
    (left.into_any_element(), middle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_countdowns() {
        assert_eq!(window_label(300), "5h");
        assert_eq!(window_label(60 * 24 * 7), "wk");
        assert_eq!(countdown(1000 + 3 * 3600 + 5, 1000), "3h");
        assert_eq!(countdown(1000 + 2 * 86_400 + 6 * 3600, 1000), "2d6h");
        assert_eq!(countdown(1000 + 30, 1000), "1m");
    }
}
