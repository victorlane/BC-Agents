//! BC Agents app logic without a UI. The native UI (`bca-ui`) calls these functions directly (blocking ones on its
//! background executor); changes reach it as [`Event`]s on an [`EventBus`] channel instead of Tauri events.
//!
//! Most modules are copies of the Tauri app's backend (`app/src-tauri/src`) with the Tauri types removed; the Tauri
//! app stays as it is until the native UI reaches parity.

pub mod agents;
pub mod antigravity;
pub mod app;
pub mod bots;
pub mod clamshell;
pub mod clis;
pub mod config;
pub mod daily;
pub mod events;
pub mod filepreview;
pub mod files;
pub mod fleet;
pub mod goals;
pub mod hindsight;
pub mod input;
pub mod jev;
pub mod language;
pub mod layout;
pub mod lid;
pub mod limits;
pub mod models;
pub mod notify;
pub mod pm;
pub mod power;
pub mod progress;
pub mod projects;
pub mod projectscan;
pub mod quota;
pub mod qwen;
pub mod remote;
pub mod resources;
pub mod search;
pub mod seen;
pub mod session;
pub mod setup;
pub mod stale;
pub mod statusline;
pub mod taskgoals;
pub mod tasks;
pub mod update;
pub mod workbuddy;

pub use app::AppCore;
pub use config::Config;
pub use events::{Event, EventBus};

#[cfg(target_os = "macos")]
pub fn preferred_language() -> Option<String> {
    objc2_foundation::NSLocale::preferredLanguages().firstObject().map(|l| l.to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn preferred_language() -> Option<String> {
    bca::platform::user_locale()
}

/// Chinese for a Chinese system, English for anything else, as macOS's own menu items (About, Hide, Quit) do: what
/// "Follow the Mac" means for the window and the menu bar (`language::chinese_for`).
pub fn menu_in_chinese(preferred: Option<&str>) -> bool {
    preferred.is_some_and(|l| l.starts_with("zh"))
}

/// The language of the window, the menu bar and the messages this side sends (`tr`, `trf!`): the choice in the
/// app's home (BC Agents → Language), else the system's language; precedence in `bca::lang`. Read once per launch,
/// so a new choice applies after a restart. Chinese in unit tests, whose expectations are written in Chinese.
pub fn ui_chinese() -> bool {
    if cfg!(test) {
        return true;
    }
    static CHINESE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CHINESE.get_or_init(|| language::chinese_for(bca::lang::choice_in(&bca::agent::bca_home()), preferred_language().as_deref()))
}

/// A message the UI shows, in the chosen language.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if ui_chinese() { zh } else { en }
}

/// `format!` with a Chinese and an English template, picked like `tr`.
#[macro_export]
macro_rules! trf {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::ui_chinese() { format!($zh $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

#[cfg(test)]
mod tests {
    use super::menu_in_chinese;

    #[test]
    fn the_menu_is_chinese_only_on_a_chinese_system() {
        assert!(menu_in_chinese(Some("zh-Hans-CN")) && menu_in_chinese(Some("zh-Hant-TW")));
        assert!(!menu_in_chinese(Some("en-US")) && !menu_in_chinese(Some("ja-JP")) && !menu_in_chinese(None));
    }
}
