//! BC Agents' shared logic: both the command line (`bca`) and the desktop app (`app/src-tauri`) use these modules.

/// Fingerprint of this crate's `src/` (see `build.rs`). `bca version` prints it; the desktop app compares it
/// with its own to notice a CLI built from other source.
pub const SOURCE: &str = env!("BCA_SOURCE");

pub mod actions;
pub mod app_session;
pub mod app_statusline;
pub mod agent;
pub mod agents_spec;
pub mod bridge;
pub mod checkpoint;
pub mod clis;
pub mod browser;
pub mod web;
pub mod commands;
pub mod computer;
pub mod find;
pub mod hindsight;
pub mod hook;
pub mod inbox;
pub mod lang;
pub mod launch;
pub mod launch_failure;
pub mod memory;
pub mod menu;
pub mod node_runtime;
pub mod platform;
pub mod remote;
pub mod sidebar;
pub mod status;
pub mod supervision;
pub mod stepfun;
pub mod subprocess;
pub mod qwen;
pub mod tabs;
pub mod tmux;
pub mod topic;
pub mod user_agents;
pub mod workspace;
