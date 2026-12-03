//! Daily Analysis: the resident agent pinned below the Project Manager in the sidebar. It opens in its own folder
//! (`<home>/daily`), whose CLAUDE.md / AGENTS.md holds its duties. Analysis runs on request; scheduling is up to the user.

use crate::config::Config;

pub const TASK_NAME: &str = "Daily Analysis";

const BRIEF: &str = "# Daily Analysis

You live in BC Agents as the task \"Daily Analysis\". When the user says \"Start analysis <date>\", sum up each project's progress, blockers and open decisions for that day; otherwise answer follow-up questions. Lead with the conclusion.

1. First check the current sessions with `bca status --json`, then read only the relevant projects' HANDOFF.md, CHANGELOG.md and the records for that date. Keep the current state apart from what happened that day.
2. Read local security reviews, cloud machine costs or agent usage reports only when the user has set them up and allowed it; when a source is missing, say it is not configured. Do not invent numbers or call private scripts that do not exist. Keep estimates apart from actual bills.
3. In the reply, list first what the user needs to decide or handle, then each project's progress and blockers; use only numbers from sources you actually read. The report stays in this conversation unless the user names an output folder.
4. Do not change project code, databases, cloud resources or credentials; do not pass messages to other sessions; do not grant or revoke permissions; do not send or push anything out.

This version installs no schedule. For a daily scheduled analysis, the user sets up a scheduler that calls `bca tell`; permission to schedule does not replace the data access above.
";

/// The folder exists and its instructions are current. Returns the folder as tasks store it (canonical).
pub fn ensure_dir(cfg: &Config) -> Result<String, String> {
    crate::pm::ensure_role_dir(cfg, "daily", BRIEF)
}

#[cfg(test)]
mod tests {
    use super::*;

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
