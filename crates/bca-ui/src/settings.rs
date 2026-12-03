//! The native UI's own settings, in `<app home>/ui.json`: appearance for now (light by default).

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub appearance: Appearance,
    /// Which agent each pinned role (`pm`, `daily`) and bot (`bot:<id>`) runs; asked the first time.
    pub kinds: std::collections::BTreeMap<String, String>,
    /// Built-in roles (`pm`, `daily`) deleted from the Bots page; Restore Built-ins brings them back.
    pub hidden_roles: Vec<String>,
}

/// Hides (`hidden`) or shows a built-in role on the Bots page.
pub fn set_role_hidden(home: &Path, role: &str, hidden: bool) -> Result<(), String> {
    let mut settings = load(home);
    settings.hidden_roles.retain(|r| r != role);
    if hidden {
        settings.hidden_roles.push(role.to_string());
    }
    save(home, &settings)
}

/// Remembers the agent a role or bot runs.
pub fn set_kind(home: &Path, role: &str, kind: &str) -> Result<(), String> {
    let mut settings = load(home);
    settings.kinds.insert(role.to_string(), kind.to_string());
    save(home, &settings)
}

const FILE: &str = "ui.json";

pub fn load(home: &Path) -> UiSettings {
    std::fs::read_to_string(home.join(FILE)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(home: &Path, settings: &UiSettings) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    bca::app_session::write_atomic(&home.join(FILE), &text)
}

/// Saves `appearance` and repaints the window in it.
pub fn apply_appearance(home: &Path, appearance: Appearance, window: &mut gpui::Window, cx: &mut gpui::App) -> Result<(), String> {
    let mut settings = load(home);
    settings.appearance = appearance;
    let saved = save(home, &settings);
    crate::theme::install(theme_mode(appearance), cx);
    window.refresh();
    saved
}

pub fn theme_mode(appearance: Appearance) -> gpui_component::ThemeMode {
    match appearance {
        Appearance::Light => gpui_component::ThemeMode::Light,
        Appearance::Dark => gpui_component::ThemeMode::Dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_default_light() {
        let dir = std::env::temp_dir().join(format!("bca-ui-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir).appearance, Appearance::Light);
        save(&dir, &UiSettings { appearance: Appearance::Dark, ..Default::default() }).unwrap();
        assert_eq!(load(&dir).appearance, Appearance::Dark);
        set_kind(&dir, "pm", "codex").unwrap();
        let back = load(&dir);
        assert_eq!((back.appearance, back.kinds.get("pm").map(String::as_str)), (Appearance::Dark, Some("codex")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
