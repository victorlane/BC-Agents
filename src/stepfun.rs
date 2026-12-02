//! StepFun uses an isolated Pi runtime; credentials enter only through hk's child environment.

use crate::agent::{Res, is_safe_name, bca_home};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MODELS: &str = include_str!("../integrations/stepfun/models.json");
const EXTENSION: &str = include_str!("../integrations/stepfun/extension.mjs");

pub fn runtime_path() -> PathBuf {
    std::env::var_os("BCA_STEPFUN_RUNTIME").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(default_runtime_path)
}

/// Where BC Agents sets up StepFun's Pi runtime when `BCA_STEPFUN_RUNTIME` does not say.
pub fn default_runtime_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".local/share/bca/stepfun/node_modules/@mariozechner/pi-coding-agent/dist/cli.js")
}

/// Why `bca stepfun` cannot start yet: its Pi runtime is not set up. Also asked by `bca new stepfun` before it
/// starts anything, so a missing runtime is explained instead of leaving an ended conversation behind.
pub fn setup_problem() -> Option<&'static str> {
    runtime_problem(&runtime_path())
}

/// `setup_problem` for the runtime at `runtime` (`bca new` passes the path it gives the new pane).
pub fn runtime_problem(runtime: &Path) -> Option<&'static str> {
    (!runtime.is_file()).then(|| crate::lang::tr(
        "StepFun 会话引擎尚未准备，请按 integrations/stepfun/README.md 配置 Pi 0.73.1",
        "The StepFun session engine is not set up yet; configure Pi 0.73.1 as integrations/stepfun/README.md says",
    ))
}

pub fn run(args: &[String]) -> Res<()> {
    let runtime = runtime_path();
    if let Some(problem) = setup_problem() {
        return Err(problem.into());
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    if std::env::var_os("STEP_API_KEY").is_none_or(|key| key.is_empty()) {
        // Re-enter only after the vault has supplied the environment. No credential appears in argv or files.
        let vault = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/bin/hk");
        let mut cmd = crate::platform::command(vault);
        cmd.args(["run", "StepFun · BC Agents", "--"]).arg(&executable).arg("stepfun").args(args);
        return execute(cmd);
    }
    let home = bca_home().join("stepfun");
    let sessions = home.join("sessions");
    std::fs::create_dir_all(&sessions).map_err(|e| e.to_string())?;
    // Other StepFun sessions may be loading these right now: each is replaced whole, never seen half-written.
    let extension = home.join("extension.mjs");
    crate::app_session::write_atomic(&home.join("catalog.json"), MODELS)?;
    crate::app_session::write_atomic(&extension, EXTENSION)?;
    let mut cmd = crate::platform::command("node");
    cmd.arg(runtime).args(["--no-extensions", "--no-skills", "--no-prompt-templates", "--no-themes"])
        .arg("--extension").arg(extension).args(["--provider", "stepfun", "--model", "step-3.7-flash"])
        .arg("--session-dir").arg(&sessions)
        .env("PI_CODING_AGENT_DIR", &home)
        .env("PI_OFFLINE", "1")
        .env("PI_TELEMETRY", "0")
        .env("BCA_STEPFUN_BIN", executable);
    if let Some(session) = agent_session(&sessions, args, std::env::var("BCA_ID").ok(), std::env::var_os("BCA_STATUS_OWNER"))? {
        cmd.arg("--session").arg(session);
    }
    cmd.args(args);
    execute(cmd)
}

/// The agent's own session file, `<BCA_ID>.jsonl`, unless the caller named one. A session started from inside
/// an agent (its bash tool) inherits BCA_ID, but also BCA_STATUS_OWNER, which the outer session's status
/// extension set: that one gets a session of its own instead of opening the agent's file at the same time.
fn agent_session(sessions: &Path, args: &[String], id: Option<String>, owner: Option<OsString>) -> Res<Option<PathBuf>> {
    if args.iter().any(|a| a == "--session") || owner.is_some_and(|o| !o.is_empty()) {
        return Ok(None);
    }
    let Some(id) = id else { return Ok(None) };
    if !is_safe_name(&id) { return Err(crate::lang::tr("BCA_ID 不是合法名字", "BCA_ID is not a valid name").into()); }
    Ok(Some(sessions.join(format!("{id}.jsonl"))))
}

fn execute(mut cmd: Command) -> Res<()> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec().to_string())
    }
    #[cfg(not(unix))]
    {
        let status = cmd.status().map_err(|e| e.to_string())?;
        if status.success() { Ok(()) } else { Err(crate::trf!("StepFun 退出: {status}", "StepFun exited: {status}")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_session_does_not_open_the_agents_session_file() {
        let sessions = Path::new("/s");
        let none: &[String] = &[];
        assert_eq!(agent_session(sessions, none, Some("a1".into()), None).unwrap(), Some(PathBuf::from("/s/a1.jsonl")));
        assert_eq!(agent_session(sessions, none, Some("a1".into()), Some("".into())).unwrap(), Some(PathBuf::from("/s/a1.jsonl")));
        assert_eq!(agent_session(sessions, none, Some("a1".into()), Some("4242".into())).unwrap(), None);
        assert_eq!(agent_session(sessions, &["--session".into(), "/x.jsonl".into()], Some("a1".into()), None).unwrap(), None);
        assert_eq!(agent_session(sessions, none, None, None).unwrap(), None);
        assert!(agent_session(sessions, none, Some("../x".into()), None).is_err());
    }

    #[test]
    fn the_extension_reports_like_pis_own() {
        assert!(EXTENSION.contains("BCA_STATUS_OWNER") && EXTENSION.contains("Array.isArray(last?.content)"));
        assert!(EXTENSION.contains("SIGKILL") && EXTENSION.contains(r#"event.reason === "quit""#));
        assert!(!EXTENSION.contains("console."));
    }
}
