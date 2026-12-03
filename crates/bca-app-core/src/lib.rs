//! BC Agents app logic without a UI. The native UI (`bca-ui`) calls these functions directly (blocking ones on its
//! background executor); changes reach it as [`Event`]s on an [`EventBus`] channel instead of Tauri events.
//!
//! Most modules began as copies of the retired Tauri app's backend with the Tauri types removed.

pub mod agents;
pub mod antigravity;
pub mod app;
pub mod automations;
pub mod bots;
pub mod changes;
pub mod clamshell;
pub mod clis;
pub mod config;
pub mod daily;
pub mod events;
pub mod filepreview;
pub mod files;
pub mod fleet;
pub mod gitflow;
pub mod goalruns;
pub mod leads;
pub mod goals;
pub mod hindsight;
pub mod idle;
pub mod input;
pub mod isolation;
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
pub mod sourcework;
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

