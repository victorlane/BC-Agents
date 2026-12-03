//! Daily Analysis: the resident agent pinned below the Project Manager in the sidebar. It opens in its own folder
//! (`<home>/daily`), whose CLAUDE.md / AGENTS.md hold its duties. An analysis is requested by hand, or on a schedule
//! by the built-in automation `daily-analysis` (`bca::automation::DAILY_ID`), off until the user turns it on.

use crate::config::Config;

pub const TASK_NAME: &str = "Daily Analysis";

const BRIEF: &str = "# Daily Analysis

You live in BC Agents as the task \"Daily Analysis\". When the user says \"Start analysis <date>\", summarize that day's progress, blockers and open decisions across the projects; answer follow-up questions too. Lead with the conclusion.

1. First run `bca status --json` to see the current conversations, then read only the relevant projects' HANDOFF.md, CHANGELOG.md and the notes for that date. Keep the current state separate from what happened that day.
2. Read local security reviews, cloud spending or agent usage reports only when the user has set them up and allowed it; when a source is missing, say it is not set up. Do not invent numbers or call private scripts that do not exist. Keep estimates apart from actual bills.
3. In the reply, list first what the user needs to decide or handle, then each project's progress and blockers; use numbers only from sources you actually read. The report stays in this conversation unless the user names an output folder.
4. Do not change project code, databases, cloud resources or credentials, pass messages to other conversations, grant or revoke permissions, or send or push anything outside.

BC Agents can ask you on a schedule: its built-in Daily Analysis automation (Automations page, off until the user turns it on) sends \"Start analysis <date>\" while the app runs. Permission to schedule does not replace the data access permissions above.
";

/// The folder exists and its instructions are current. Returns the folder as tasks store it (canonical).
pub fn ensure_dir(cfg: &Config) -> Result<String, String> {
    crate::pm::ensure_role_dir(cfg, "daily", BRIEF)
}

/// Today in local time as `YYYY-MM-DD`.
pub fn today() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    match bca::platform::broken_down(now, true) {
        Some(tm) => format!("{:04}-{:02}-{:02}", tm.year + 1900, tm.mon + 1, tm.mday),
        None => String::new(),
    }
}

/// What asks for one day's analysis (the phrase its instructions answer to).
pub fn request_text(date: &str) -> String {
    format!("Start analysis {}", date.trim())
}

/// A date the request may name: `YYYY-MM-DD`.
pub fn valid_date(date: &str) -> bool {
    let b = date.trim().as_bytes();
    b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
}

/// Only a Claude or Codex conversation that is up takes a queued message.
pub fn can_take(agent: &bca::agent::Agent) -> bool {
    use bca::status::Status;
    matches!(agent.kind, bca::agent::Kind::Codex | bca::agent::Kind::Claude)
        && matches!(agent.status, Status::Running | Status::Idle | Status::NeedsReply)
}

/// Queues "Start analysis <date>" to the daily conversation; it is delivered once the conversation is free.
pub fn request(cfg: &Config, agent: &bca::agent::Agent, date: &str) -> Result<(), String> {
    if !valid_date(date) {
        return Err("Write the date as YYYY-MM-DD".into());
    }
    if !can_take(agent) {
        return Err("The Daily Analysis conversation can't take messages right now; open it and type the request".into());
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    bca::inbox::enqueue(&cfg.home, agent, &format!("daily-{stamp}"), &request_text(date), None, None).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_name_a_real_looking_date() {
        assert!(valid_date("2026-12-02") && valid_date(" 2026-12-02 "));
        assert!(!valid_date("2026-1-2") && !valid_date("today") && !valid_date("2026/12/02"));
        assert_eq!(request_text("2026-12-02"), "Start analysis 2026-12-02");
        assert!(valid_date(&today()));
    }

    #[test]
    fn daily_gets_its_own_folder_with_instructions_next_to_the_project_manager() {
        let home = std::env::temp_dir().join(format!("bca-daily-test-{}", std::process::id()));
        let cfg = Config { home: home.clone(), socket: "s".into(), bca_bin: "bca".into(), user_statusline: None };
        let daily = ensure_dir(&cfg).unwrap();
        let pm = crate::pm::ensure_dir(&cfg).unwrap();
        assert_ne!(daily, pm);
        let brief = std::fs::read_to_string(std::path::Path::new(&daily).join("CLAUDE.md")).unwrap();
        assert!(brief.contains("Start analysis <date>"));
        assert_eq!(brief, std::fs::read_to_string(std::path::Path::new(&daily).join("AGENTS.md")).unwrap());
        std::fs::remove_dir_all(home).unwrap();
    }
}
