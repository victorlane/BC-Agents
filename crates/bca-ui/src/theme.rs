//! The BC Agents look for gpui-component: Apple-style light window (the default) and a dark variant, both with BC
//! green (#006838) as the accent and selection colour. See the design canvas for the reference.

use gpui::App;
use gpui_component::{Theme, ThemeMode, ThemeRegistry};

pub const LIGHT: &str = "BC Agents Light";
pub const DARK: &str = "BC Agents Dark";

const THEMES: &str = r##"{
  "name": "BC Agents",
  "author": "BmLabs",
  "themes": [
    {
      "is_default": true,
      "name": "BC Agents Light",
      "mode": "light",
      "colors": {
        "background": "#ffffff",
        "foreground": "#1d1d1f",
        "border": "#e3e5e3",
        "muted.background": "#f2f4f2",
        "muted.foreground": "#6e6e73",
        "accent.background": "#e7f1ec",
        "accent.foreground": "#1d1d1f",
        "primary.background": "#006838",
        "primary.hover.background": "#005a30",
        "primary.active.background": "#004d29",
        "primary.foreground": "#ffffff",
        "ring": "#006838",
        "input.border": "#d1d5d1",
        "popover.background": "#fbfcfb",
        "popover.foreground": "#1d1d1f",
        "list.background": "#ffffff",
        "list.hover.background": "#eef2ef",
        "list.active.background": "#00683822",
        "list.active.border": "#006838",
        "link": "#006838",
        "link.hover": "#004d29",
        "sidebar.background": "#eff2ef",
        "sidebar.foreground": "#1d1d1f",
        "sidebar.border": "#d9ddd9",
        "sidebar.accent.background": "#006838",
        "sidebar.accent.foreground": "#ffffff",
        "sidebar.primary.background": "#006838",
        "sidebar.primary.foreground": "#ffffff",
        "tab_bar.background": "#f6f7f6",
        "tab.background": "#f6f7f6",
        "tab.active.background": "#ffffff",
        "tab.active.foreground": "#1d1d1f",
        "tab.foreground": "#6e6e73",
        "title_bar.background": "#eff2ef",
        "title_bar.border": "#d9ddd9",
        "scrollbar.thumb.background": "#00000033"
      }
    },
    {
      "name": "BC Agents Dark",
      "mode": "dark",
      "colors": {
        "background": "#151917",
        "foreground": "#e9efe9",
        "border": "#27302b",
        "muted.background": "#1c221f",
        "muted.foreground": "#9aa59e",
        "accent.background": "#1f2a24",
        "accent.foreground": "#e9efe9",
        "primary.background": "#00a651",
        "primary.hover.background": "#0bb35d",
        "primary.active.background": "#009146",
        "primary.foreground": "#04140b",
        "ring": "#00a651",
        "input.border": "#2c3630",
        "popover.background": "#1a201c",
        "popover.foreground": "#e9efe9",
        "list.background": "#151917",
        "list.hover.background": "#1e2621",
        "list.active.background": "#00a65133",
        "list.active.border": "#00a651",
        "link": "#3ccf7f",
        "link.hover": "#6fe0a2",
        "sidebar.background": "#111513",
        "sidebar.foreground": "#e9efe9",
        "sidebar.border": "#27302b",
        "sidebar.accent.background": "#006838",
        "sidebar.accent.foreground": "#ffffff",
        "sidebar.primary.background": "#00a651",
        "sidebar.primary.foreground": "#04140b",
        "tab_bar.background": "#111513",
        "tab.background": "#111513",
        "tab.active.background": "#151917",
        "tab.active.foreground": "#e9efe9",
        "tab.foreground": "#9aa59e",
        "title_bar.background": "#111513",
        "title_bar.border": "#27302b",
        "scrollbar.thumb.background": "#ffffff33"
      }
    }
  ]
}"##;

/// Registers the BC Agents themes and switches to `mode`.
pub fn install(mode: ThemeMode, cx: &mut App) {
    if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(THEMES) {
        eprintln!("bc-agents: theme: {e}");
    }
    let name = if mode.is_dark() { DARK } else { LIGHT };
    if let Some(config) = ThemeRegistry::global(cx).themes().get(name).cloned() {
        Theme::global_mut(cx).apply_config(&config);
    }
    let theme = Theme::global_mut(cx);
    theme.font_family = if cfg!(windows) { "Segoe UI".into() } else { ".SystemUIFont".into() };
    theme.radius = gpui::px(7.);
    theme.radius_lg = gpui::px(10.);
}
