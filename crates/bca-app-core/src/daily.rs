//! 每日分析：侧栏里钉在项目经理下面的常驻 agent。它在自己的文件夹里开（`<home>/daily`），那里的 CLAUDE.md／AGENTS.md
//! 写着职责。可手动请求分析；定时触发由用户自行配置。

use crate::config::Config;

pub const TASK_NAME: &str = "每日分析";

const BRIEF: &str = "# 每日分析

你常驻在 BC Agents，任务名「每日分析」。用户说「开始分析 <日期>」时，汇总当天各项目的推进、阻碍和需要决定的事情；平时也回答追问。用中文，先给结论。

1. 先用 `bca status --json` 查看当前会话，再只读相关项目的 HANDOFF.md、CHANGELOG.md 和日期对应的记录。当前状态与当天发生的事情分开写。
2. 只有用户配置并授权了本地安全审阅、云机花费或 Agent 用量报告时才读取；缺少来源时说明未配置，不编造数字，不调用不存在的私人脚本。估算与实际账单分开。
3. 回复先列需要用户决定或处理的事情，再列各项目推进与阻碍；数字只用实际读到的来源。报告默认留在本对话，只有用户指定输出目录才保存文件。
4. 不改项目代码、数据库、云资源或凭据，不给其它会话传话，不批准或撤销授权，不对外发送或推送。

本版本不安装定时任务。需要每日定时分析时，由用户另行配置调度器调用 `bca tell`；定时授权不能代替上述数据访问权限。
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
    format!("开始分析 {}", date.trim())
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

/// Queues "开始分析 <date>" to the daily conversation; it is delivered once the conversation is free.
pub fn request(cfg: &Config, agent: &bca::agent::Agent, date: &str) -> Result<(), String> {
    if !valid_date(date) {
        return Err(crate::tr("日期格式应为 YYYY-MM-DD", "Write the date as YYYY-MM-DD").into());
    }
    if !can_take(agent) {
        return Err(crate::tr(
            "每日分析的对话现在收不到消息，请打开对话直接输入",
            "The Daily Analysis conversation can't take messages right now; open it and type the request",
        )
        .into());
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
        assert_eq!(request_text("2026-12-02"), "开始分析 2026-12-02");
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
        assert!(brief.contains("开始分析 <日期>"));
        assert_eq!(brief, std::fs::read_to_string(std::path::Path::new(&daily).join("AGENTS.md")).unwrap());
        std::fs::remove_dir_all(home).unwrap();
    }
}
