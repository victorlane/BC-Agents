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

/// The system's preferred language tag (e.g. `en-US`), recorded for the CLI and the agents' hooks.
#[cfg(target_os = "macos")]
pub fn preferred_language() -> Option<String> {
    objc2_foundation::NSLocale::preferredLanguages().firstObject().map(|l| l.to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn preferred_language() -> Option<String> {
    bca::platform::user_locale()
}
