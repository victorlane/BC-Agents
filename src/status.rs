//! Agent status: transition rules, sort groups, display text.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Starting,
    Idle,
    Running,
    NeedsApproval,
    NeedsReply,
    Exited,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Idle => "idle",
            Status::Running => "running",
            Status::NeedsApproval => "needs approval",
            Status::NeedsReply => "needs reply",
            Status::Exited => "exited",
        }
    }

    /// The internal name (as written in JSON and the pane option `@bca_status`).
    pub fn name(self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Idle => "idle",
            Status::Running => "running",
            Status::NeedsApproval => "needs_approval",
            Status::NeedsReply => "needs_reply",
            Status::Exited => "exited",
        }
    }

    /// Sort group: lower numbers come first.
    pub fn rank(self) -> u8 {
        match self {
            Status::NeedsApproval => 0,
            Status::NeedsReply => 1,
            Status::Running => 2,
            Status::Starting | Status::Idle => 3,
            Status::Exited => 4,
        }
    }

    pub fn is_waiting(self) -> bool {
        matches!(self, Status::NeedsApproval | Status::NeedsReply)
    }
}

/// The tool is the agent putting a question to the user.
pub fn asks_user(tool_name: Option<&str>) -> bool {
    matches!(tool_name, Some("AskUserQuestion" | "ask_question" | "ask_user_question"))
}

/// Status transition: returns the new status, or `current` when unchanged.
pub fn next_status(current: Status, event: &str, tool_name: Option<&str>) -> Status {
    use Status::*;
    let asks_user = asks_user(tool_name);
    match (current, event) {
        (Starting | Exited, "SessionStart") => Idle,
        (_, "UserPromptSubmit" | "PreInvocation") => Running,
        (_, "PermissionRequest") => NeedsApproval,
        (_, "PreToolUse") if tool_name == Some("ask_permission") => NeedsApproval,
        (_, "PreToolUse") if asks_user => NeedsReply,
        (NeedsApproval, "PostToolUse" | "PermissionResult") => Running,
        (_, "PostToolUse") if asks_user => Running,
        // Activity recovers a missed startup callback or stale SessionEnd. A dead/missing pane still overrides this reported
        // status in Agent::effective_status; sub-agent events are filtered by hook::apply_event.
        (Starting | NeedsReply | Idle | Exited, "PreToolUse" | "PostToolUse") => Running,
        // StopFailure: Kimi's turn ended on an error (rate limit, network); it waits for you all the same.
        (_, "Stop" | "StopFailure" | "Interrupt") => NeedsReply,
        (_, "SessionEnd") => Exited,
        _ => current,
    }
}

/// "just now", "Nm", "Nh", "Nd".
pub fn format_age(secs: u64) -> String {
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::Status::*;
    use super::*;

    /// Walks a sequence of events, checking the status after each step.
    fn walk(start: Status, steps: &[(&str, Option<&str>, Status)]) {
        let mut cur = start;
        for (i, (event, tool, want)) in steps.iter().enumerate() {
            cur = next_status(cur, event, *tool);
            assert_eq!(cur, *want, "after step {} {}", i + 1, event);
        }
    }

    #[test]
    fn single_rules() {
        assert_eq!(next_status(Starting, "SessionStart", None), Idle);
        assert_eq!(next_status(Running, "SessionStart", None), Running);
        assert_eq!(next_status(NeedsReply, "SessionStart", None), NeedsReply);
        assert_eq!(next_status(Idle, "UserPromptSubmit", None), Running);
        assert_eq!(next_status(Idle, "PermissionRequest", None), NeedsApproval);
        assert_eq!(next_status(Running, "PreToolUse", Some("AskUserQuestion")), NeedsReply);
        assert_eq!(next_status(Running, "PreToolUse", Some("Bash")), Running);
        assert_eq!(next_status(Idle, "PreToolUse", Some("Bash")), Running);
        assert_eq!(next_status(NeedsApproval, "PostToolUse", Some("Bash")), Running);
        // Kimi Code: approved or rejected, it carries on.
        assert_eq!(next_status(NeedsApproval, "PermissionResult", Some("Bash")), Running);
        assert_eq!(next_status(NeedsReply, "PermissionResult", Some("Bash")), NeedsReply);
        assert_eq!(next_status(NeedsReply, "PostToolUse", Some("AskUserQuestion")), Running);
        assert_eq!(next_status(Running, "Stop", None), NeedsReply);
        assert_eq!(next_status(Running, "Interrupt", None), NeedsReply);
        assert_eq!(next_status(NeedsReply, "Interrupt", None), NeedsReply);
        assert_eq!(next_status(Running, "SessionEnd", None), Exited);
        assert_eq!(next_status(Running, "Notification", None), Running);
        assert_eq!(next_status(NeedsApproval, "Whatever", None), NeedsApproval);
    }

    #[test]
    fn a_tool_starting_after_stop_means_it_is_working_again() {
        // Woken without a prompt (a background job finished, a message from another session): no UserPromptSubmit,
        // but its own tools still report. Sub-agents' tools never get here (see hook::apply_event).
        // Starting counts, not only finishing: a long build or a sub-agent run would otherwise show "waiting" throughout.
        assert_eq!(next_status(NeedsReply, "PreToolUse", Some("Bash")), Running);
        assert_eq!(next_status(NeedsApproval, "PreToolUse", Some("Bash")), NeedsApproval);
        assert_eq!(next_status(NeedsReply, "PostToolUse", Some("Bash")), Running);
        assert_eq!(next_status(Idle, "PostToolUse", Some("Read")), Running);
    }

    #[test]
    fn tool_activity_recovers_a_missed_startup_callback() {
        for event in ["PreToolUse", "PostToolUse"] {
            assert_eq!(next_status(Starting, event, Some("Bash")), Running);
        }
        assert_eq!(next_status(Starting, "PreToolUse", Some("AskUserQuestion")), NeedsReply);
        assert_eq!(next_status(Starting, "PermissionRequest", None), NeedsApproval);
    }

    #[test]
    fn fresh_activity_after_session_end_recovers_the_reported_state() {
        for (event, tool, expected) in [
            ("UserPromptSubmit", None, Running),
            ("PreToolUse", Some("Bash"), Running),
            ("PostToolUse", Some("Read"), Running),
            ("PreToolUse", Some("AskUserQuestion"), NeedsReply),
            ("PermissionRequest", None, NeedsApproval),
            ("Stop", None, NeedsReply),
            ("Interrupt", None, NeedsReply),
            ("SessionStart", None, Idle),
        ] {
            assert_eq!(next_status(Exited, event, tool), expected, "{event}");
        }
        assert_eq!(next_status(Exited, "SessionEnd", None), Exited);
        assert_eq!(next_status(Exited, "Unknown", None), Exited);
    }

    #[test]
    fn claude_manual_sequence() {
        walk(
            Starting,
            &[
                ("SessionStart", None, Idle),
                ("UserPromptSubmit", None, Running),
                ("PreToolUse", Some("Bash"), Running),
                ("PermissionRequest", Some("Bash"), NeedsApproval),
                ("PostToolUse", Some("Bash"), Running),
                ("Stop", None, NeedsReply),
            ],
        );
    }

    #[test]
    fn claude_auto_sequence() {
        walk(
            Starting,
            &[
                ("UserPromptSubmit", None, Running),
                ("PreToolUse", Some("Read"), Running),
                ("PostToolUse", Some("Read"), Running),
                ("PreToolUse", Some("Edit"), Running),
                ("PostToolUse", Some("Edit"), Running),
                ("Stop", None, NeedsReply),
            ],
        );
    }

    #[test]
    fn codex_approval_sequence() {
        walk(
            Starting,
            &[
                ("SessionStart", None, Idle),
                ("UserPromptSubmit", None, Running),
                ("PreToolUse", Some("Bash"), Running),
                ("PermissionRequest", Some("Bash"), NeedsApproval),
                ("PostToolUse", Some("Bash"), Running),
                ("PreToolUse", Some("Bash"), Running),
                ("PostToolUse", Some("Bash"), Running),
                ("Stop", None, NeedsReply),
            ],
        );
    }

    #[test]
    fn codex_interrupt_and_quit() {
        walk(
            Idle,
            &[
                ("UserPromptSubmit", None, Running),
                ("PreToolUse", Some("Bash"), Running),
                ("Interrupt", None, NeedsReply),
                ("Interrupt", None, NeedsReply),
                ("SessionEnd", None, Exited),
            ],
        );
    }

    #[test]
    fn ask_user_question_cycle() {
        walk(
            Running,
            &[
                ("PreToolUse", Some("AskUserQuestion"), NeedsReply),
                ("PostToolUse", Some("AskUserQuestion"), Running),
            ],
        );
    }

    #[test]
    fn rank_order() {
        let mut all = [Exited, Idle, Running, NeedsReply, Starting, NeedsApproval];
        all.sort_by_key(|s| s.rank());
        assert_eq!(all[0], NeedsApproval);
        assert_eq!(all[1], NeedsReply);
        assert_eq!(all[2], Running);
        assert_eq!(all[5], Exited);
        assert_eq!(Idle.rank(), Starting.rank());
    }

    #[test]
    fn age_format() {
        assert_eq!(format_age(0), "just now");
        assert_eq!(format_age(59), "just now");
        assert_eq!(format_age(60), "1m");
        assert_eq!(format_age(3599), "59m");
        assert_eq!(format_age(3600), "1h");
        assert_eq!(format_age(86399), "23h");
        assert_eq!(format_age(86400), "1d");
        assert_eq!(format_age(86400 * 5 + 99), "5d");
    }

    #[test]
    fn name_matches_serde() {
        for s in [Starting, Idle, Running, NeedsApproval, NeedsReply, Exited] {
            assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{}\"", s.name()));
        }
    }

    #[test]
    fn serde_names() {
        assert_eq!(serde_json::to_string(&NeedsApproval).unwrap(), "\"needs_approval\"");
        assert_eq!(serde_json::from_str::<Status>("\"needs_reply\"").unwrap(), NeedsReply);
    }
}
