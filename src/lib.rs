//! BC Agents' shared logic: both the command line (`bca`) and the desktop app (`crates/bca-app-core`) use these modules.

/// Fingerprint of this crate's `src/` (see `build.rs`). `bca version` prints it, so a CLI built from other
/// source can be told apart.
pub const SOURCE: &str = env!("BCA_SOURCE");

pub mod actions;
pub mod added;
pub mod app_session;
pub mod app_statusline;
pub mod agent;
pub mod automation;
pub mod bot;
pub mod agents_spec;
pub mod branch;
pub mod changes;
pub mod bridge;
pub mod checkpoint;
pub mod clis;
pub mod browser;
pub mod web;
pub mod commands;
pub mod computer;
pub mod diff;
pub mod find;
pub mod goals;
pub mod hindsight;
pub mod hook;
pub mod inbox;
pub mod launch;
pub mod lead;
pub mod launch_failure;
pub mod mcp;
pub mod mcp_import;
pub mod mcp_client;
pub mod memory;
pub mod menu;
pub mod node_runtime;
pub mod platform;
pub mod remote;
pub mod review;
pub mod sandbox;
pub mod sidebar;
pub mod sign;
pub mod status;
pub mod supervision;
pub mod stepfun;
pub mod subprocess;
pub mod qwen;
pub mod tabs;
pub mod tasksource;
pub mod tmux;
pub mod topic;
pub mod user_agents;
pub mod workspace;
