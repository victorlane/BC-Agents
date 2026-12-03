//! Keep awake, closed-lid mode and Computer Use in Settings (the Tauri app's cup menu, `power.ts`, and the
//! Computer Use rows of its checklist; docs/STEAMCUP.md and docs/COMPUTER-USE.md). The words and the next step for
//! each state live here; the page is `preferences.rs`.

use bca_app_core::AppCore;
use bca_app_core::lid::{self, Stop};
use bca_app_core::power::{Mode, Status};

/// The keep-awake modes as the cup menu named them.
pub const MODES: [(Mode, &str); 3] = [(Mode::Off, "Normal Sleep"), (Mode::System, "Stay Awake"), (Mode::Display, "Keep Display On")];

/// The timer choices in minutes; `None` keeps the computer awake until changed.
pub const TIMERS: [Option<u32>; 6] = [None, Some(30), Some(60), Some(120), Some(240), Some(480)];

pub fn timer_label(minutes: Option<u32>) -> String {
    match minutes {
        None => "Indefinitely".into(),
        Some(m) if m < 60 => format!("{m} min"),
        Some(m) => format!("{} h", m / 60),
    }
}

/// What is left of a timer ending at `until` (milliseconds), as `h:mm`.
pub fn remaining(until: u64, now_millis: u64) -> String {
    let minutes = until.saturating_sub(now_millis).div_ceil(60_000);
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

/// The closed-lid button's next step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LidStep {
    /// Turn it on (permission already granted).
    Enable,
    /// Ask for the administrator password once, then turn it on.
    Authorize,
    /// It is on but stopped with an error: try again.
    Retry,
    Disable,
}

pub fn lid_step(lid: &lid::Status) -> LidStep {
    match (lid.enabled, lid.ready, lid.error.is_some()) {
        (_, false, _) => LidStep::Authorize,
        (true, true, true) => LidStep::Retry,
        (true, true, false) => LidStep::Disable,
        (false, true, _) => LidStep::Enable,
    }
}

pub fn step_label(step: LidStep) -> &'static str {
    match step {
        LidStep::Enable => "Run with Lid Closed",
        LidStep::Authorize => "Authorize and Run with Lid Closed…",
        LidStep::Retry => "Turn Lid-Closed Mode Back On",
        LidStep::Disable => "Turn Off",
    }
}

/// What the words call this computer.
const MACHINE: &str = if cfg!(target_os = "macos") { "Mac" } else { "PC" };

/// One line on what closed-lid mode is doing now.
pub fn lid_line(status: &Status) -> String {
    let lid = &status.lid;
    match (lid.paused, lid.active, lid.enabled) {
        (Some(Stop::Hot), _, _) => format!("Paused: too hot. It resumes when the {MACHINE} cools down."),
        (Some(Stop::LowBattery), _, _) => format!("Paused: low battery. It resumes when the {MACHINE} is plugged in."),
        (None, true, _) => format!("On: the {MACHINE} keeps working with the lid closed."),
        (None, false, true) if status.mode == Mode::Off => format!("On for the next keep-awake: the {MACHINE} sleeps normally now."),
        (None, false, true) => "On, waiting to start.".into(),
        (None, false, false) if !lid.ready => "Off. The first time needs an administrator password.".into(),
        // Windows: lid mode sets the power plan's lid action to Do nothing and puts the old one back after.
        (None, false, false) if cfg!(windows) => "Off: closing the lid does what Windows' power plan says (usually sleep).".into(),
        (None, false, false) => format!("Off: closing the lid puts the {MACHINE} to sleep."),
    }
}

/// Runs a closed-lid step. Blocking: on macOS authorizing waits for the person at the administrator prompt (Windows
/// needs none).
pub fn change_lid(core: &AppCore, step: LidStep) -> Result<Status, String> {
    if step == LidStep::Authorize {
        core.power_lid_setup()?;
    }
    core.power_lid(step != LidStep::Disable)
}

/// What the Computer Use row says and its button, from `bca_app_core::setup::computer_status`.
pub fn computer_line(state: Option<&str>) -> (&'static str, Option<&'static str>) {
    match state {
        None => ("Checking…", None),
        Some("ready") => ("Ready: agents can see and use apps through BC Agents Computer Use.", Some("Permissions…")),
        Some("permissions") => ("Installed. Allow Accessibility and Screen Recording for BC Agents Computer Use.", Some("Allow…")),
        Some("install") => ("Not set up. BC Agents carries the helper; setting it up installs it in ~/Applications.", Some("Set Up")),
        Some(_) => ("Not available in this build of BC Agents.", None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(mode: Mode, lid: lid::Status) -> Status {
        Status { mode, until: None, minutes: None, lid }
    }

    #[test]
    fn timers_read_as_the_cup_menu_did() {
        let labels: Vec<String> = TIMERS.iter().map(|m| timer_label(*m)).collect();
        assert_eq!(labels, ["Indefinitely", "30 min", "1 h", "2 h", "4 h", "8 h"]);
        assert_eq!(remaining(10 * 60_000 + 61 * 60_000, 10 * 60_000), "1:01");
        assert_eq!(remaining(5, 10), "0:00");
        assert_eq!(remaining(30_001, 0), "0:01");
    }

    #[test]
    fn the_lid_button_offers_the_next_step() {
        let lid = |enabled, ready, error: Option<&str>| lid::Status { enabled, ready, error: error.map(String::from), ..Default::default() };
        assert_eq!(lid_step(&lid(false, false, None)), LidStep::Authorize);
        assert_eq!(lid_step(&lid(true, false, Some("no permission"))), LidStep::Authorize);
        assert_eq!(lid_step(&lid(false, true, None)), LidStep::Enable);
        assert_eq!(lid_step(&lid(true, true, None)), LidStep::Disable);
        assert_eq!(lid_step(&lid(true, true, Some("pmset failed"))), LidStep::Retry);
        assert_eq!(step_label(LidStep::Authorize), "Authorize and Run with Lid Closed…");
    }

    #[test]
    fn the_lid_line_says_what_is_happening() {
        let on = lid::Status { enabled: true, ready: true, active: true, ..Default::default() };
        assert!(lid_line(&status(Mode::System, on.clone())).starts_with("On:"));
        let hot = lid::Status { paused: Some(Stop::Hot), ..on.clone() };
        assert!(lid_line(&status(Mode::System, hot)).contains("too hot"));
        let idle = lid::Status { active: false, ..on };
        assert!(lid_line(&status(Mode::Off, idle)).contains("sleeps normally now"));
        assert!(lid_line(&status(Mode::Off, lid::Status::default())).contains("administrator password"));
    }

    #[test]
    fn computer_use_rows_name_the_next_step() {
        assert_eq!(computer_line(Some("install")).1, Some("Set Up"));
        assert_eq!(computer_line(Some("permissions")).1, Some("Allow…"));
        assert_eq!(computer_line(Some("missing")).1, None);
        assert_eq!(computer_line(None).0, "Checking…");
    }
}
