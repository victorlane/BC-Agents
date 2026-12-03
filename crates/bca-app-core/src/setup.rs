//! The one-click actions of the setup checklist and the first-run guide (setupcheck.ts): install an agent, sign in,
//! set up browser use in a visible BC Agents terminal tab; install the Computer Use helper and open its permission
//! window; open the notification settings. Each runs only when the person clicks it. Which commands run is decided
//! here from the agent table (`clis::Found`), never sent by the page.

use crate::config::Config;
use crate::tasks::{Changed, Pick, Tasks};
use serde::Serialize;
use bca::launch::sh_quote;
use std::process::{Command, Stdio};

/// What a checklist click runs in a terminal tab, or `None` when that agent has no such command. `get_node`: there is
/// no npm on the sessions' PATH and BC Agents can download its own Node (`bca node`), so the browser runtime, which
/// needs Node, gets it first.
pub fn terminal_command(found: &[bca::clis::Found], kind: &str, action: &str, bca_bin: &str, get_node: bool) -> Option<String> {
    let bca = sh_quote(bca_bin);
    match action {
        "browser" if get_node => return Some(format!("{bca} node install && {bca} browser install")),
        "browser" => return Some(format!("{bca} browser install")),
        "node" => return Some(format!("{bca} node install")),
        "node-update" => return Some(format!("{bca} node update")),
        _ => {}
    }
    let agent = found.iter().find(|a| a.kind == kind)?;
    match action {
        "install" => agent.install_command.clone(),
        "login" => agent.login_command.clone(),
        _ => None,
    }
}

fn user_home() -> String {
    bca::platform::home_dir().to_string_lossy().into_owned()
}

/// Opens a tab for the action: in task `task` when it still exists, else in a new task in the home folder named
/// `label`. A command (install, sign-in command, browser runtime) is typed into a terminal there, so the person sees
/// it and its progress and can answer its questions; an agent without a sign-in command is opened itself, since it
/// asks to sign in when it starts.
/// Blocking: it starts a terminal through tmux and types into it.
pub fn setup_run(cfg: &Config, tasks: &Tasks, kind: &str, action: &str, task: Option<String>, label: &str) -> Result<Changed, String> {
    let path = bca::clis::agent_path().unwrap_or_default();
    let found = bca::clis::detect(&path);
    let get_node = bca::node_runtime::platform().is_some() && bca::clis::find_program(&path, &["npm"]).is_none();
    let command = terminal_command(&found, kind, action, &cfg.bca_bin, get_node)
        .map(|c| if action == "install" { bca::clis::install_line_here(&c, &path, &user_home(), &cfg.bca_bin) } else { c });
    let opens = match (&command, action) {
        (Some(_), _) => "terminal",
        (None, "login") if found.iter().any(|a| a.kind == kind && a.path.is_some()) => kind,
        _ => return Err(format!("nothing to run for {kind} {action}")),
    };
    // Clicked again while that step's tab is still open: go back to it rather than start the step a second time.
    if let Some(open) = open_step(cfg, tasks, label) {
        return Ok(open);
    }
    let pick = Pick { model: None, effort: None };
    let existing = task.filter(|id| tasks.load(cfg).is_ok_and(|f| f.tasks.iter().any(|t| &t.id == id)));
    let changed = match existing {
        Some(id) => tasks.add_agent(cfg, &id, opens, pick)?,
        None => tasks.create(cfg, &user_home(), label, opens, pick, false)?,
    };
    if let (Some(command), Some(name)) = (command, changed.agent.as_deref()) {
        let command = if opens == "terminal" { exit_on_success(&command) } else { command };
        type_line(name, &command, label)?;
    }
    Ok(changed)
}

/// The tab a setup step named `label` already runs in (a task of that name in the home folder with a live
/// terminal), so a second click opens it instead of starting the step again.
fn open_step(cfg: &Config, tasks: &Tasks, label: &str) -> Option<Changed> {
    let file = tasks.load(cfg).ok()?;
    let home = user_home();
    let agent = file
        .tasks
        .iter()
        .filter(|t| t.name == label && t.project.trim_end_matches('/') == home.trim_end_matches('/'))
        .flat_map(|t| t.agents.iter())
        .find(|name| bca::agent::is_safe_name(name) && bca::agent::load(name).ok().flatten().is_some_and(|r| r.pane_id.is_some()))?
        .clone();
    Some(Changed { file, agent: Some(agent) })
}

/// Whether the browser runtime is installed: `bca browser doctor`, which neither starts a browser nor reads logins,
/// so it is cheap enough to ask every few seconds.
pub fn browser_ready(cfg: &Config) -> bool {
    cli_json(&cfg.bca_bin, &["browser", "doctor", "--json"]).is_some_and(|v| v["result"]["installed"] == true)
}

/// `command`, then the shell's `exit` if all of it succeeded: a plain terminal closes once its step is done (the app
/// then drops its tab), and a failure keeps the shell open so its output can be read. The subshell makes a command
/// with several parts (`a; b`) count as one. Windows shells are left as they are.
fn exit_on_success(command: &str) -> String {
    if cfg!(windows) { command.to_string() } else { format!("( {command} ) && exit") }
}

/// Names the tab and types `command` into its shell, with Return.
pub(crate) fn type_line(name: &str, command: &str, label: &str) -> Result<(), String> {
    let _lock = bca::agent::lock()?;
    let mut record = bca::agent::load(name)?.ok_or("the new terminal is gone")?;
    record.label = Some(label.to_string());
    bca::agent::save(&record)?;
    let pane = record.pane_id.ok_or("the new terminal has no pane")?;
    let tmux = bca::tmux::Tmux::from_env();
    tmux.run(["send-keys", "-t", &pane, "-l", command])?;
    tmux.run(["send-keys", "-t", &pane, "Enter"]).map(|_| ())
}

/// Whether the shell in terminal tab `agent` is waiting at its prompt: the command typed there has exited (or not
/// started yet). The tab's shell is its pane's process, which holds the terminal's foreground exactly when nothing
/// it started does. `None` when the tab or its pane is gone.
/// Blocking: tmux and `ps`.
pub fn setup_tab_idle(agent: &str) -> Option<bool> {
    let pane = bca::agent::load(agent).ok()??.pane_id?;
    let pid = bca::tmux::Tmux::from_env().run(["display-message", "-p", "-t", &pane, "#{pane_pid}"]).ok()?;
    let pid = pid.trim().to_string();
    if cfg!(windows) {
        let pid: u32 = pid.parse().ok()?;
        return Some(bca::platform::shell_idle_by_children(pid, &bca::platform::process_table()));
    }
    let limits = bca::subprocess::Limits { timeout: std::time::Duration::from_secs(5), max_bytes: 4096, own_group: true };
    let out = bca::subprocess::run(bca::platform::command("ps").args(["-o", "tpgid=", "-p", &pid]).stdin(Stdio::null()), &limits).ok()?;
    shell_idle(&pid, &String::from_utf8_lossy(&out.stdout))
}

/// `tpgid` (`ps -o tpgid=` of the pane's shell `pid`) is the terminal's foreground process group: the shell's own
/// when it is at its prompt.
fn shell_idle(pid: &str, tpgid: &str) -> Option<bool> {
    let (pid, tpgid) = (pid.trim(), tpgid.trim());
    (!pid.is_empty() && !tpgid.is_empty()).then(|| pid == tpgid)
}

#[derive(Serialize, Debug, Default)]
pub struct Extras {
    /// The browser runtime is installed (`bca browser doctor`).
    pub browser: bool,
    /// `ready`, `permissions` (installed, not yet allowed), `install` (BC Agents carries it, not installed) or
    /// `missing` (not installed and not carried).
    pub computer: String,
}

fn cli_json(bin: &str, args: &[&str]) -> Option<serde_json::Value> {
    let out = bca::platform::command(bin).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// How far browser use and Computer Use are set up. Asks the CLI's read-only doctors; the Computer Use one starts
/// the helper in the background for a moment to read its permissions, so this is asked only while the checklist is
/// open.
pub fn setup_extras(cfg: &Config) -> Extras {
    Extras { browser: browser_ready(cfg), computer: computer_status(cfg).into() }
}

/// How far Computer Use is set up (`bca computer doctor`): `ready`, `permissions`, `install` or `missing` (see
/// [`Extras::computer`]). Computer Use is a macOS helper; on Windows it is always `missing`.
pub fn computer_status(cfg: &Config) -> &'static str {
    let doctor = if cfg!(windows) { None } else { cli_json(&cfg.bca_bin, &["computer", "doctor", "--json"]) };
    doctor.as_ref().map_or("missing", computer_state)
}

/// Reads `bca computer doctor --json`.
fn computer_state(doctor: &serde_json::Value) -> &'static str {
    match doctor {
        v if v["ok"] == true => "ready",
        v if v["result"]["installed"] == true => "permissions",
        v if v["result"]["nextStep"].as_str().is_some_and(|s| s.contains("bca computer install")) => "install",
        _ => "missing",
    }
}

/// `computer`: installs the helper BC Agents carries (when it is not installed yet) and opens its permission window,
/// where the person allows it. `notifications`: opens the notification settings.
pub fn setup_open(cfg: &Config, what: &str) -> Result<(), String> {
    let bin = cfg.bca_bin.as_str();
    match what {
        "computer" => {
            let installed = cli_json(bin, &["computer", "install"]).ok_or("the Computer Use helper could not be installed")?;
            if installed["ok"] != true {
                return Err(installed["error"]["message"].as_str().unwrap_or("the Computer Use helper could not be installed").to_string());
            }
            run(bca::platform::command(bin).args(["computer", "permissions"]))
        }
        "notifications" if cfg!(windows) => bca::platform::open_target("ms-settings:notifications"),
        "notifications" => run(bca::platform::command("/usr/bin/open").arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")),
        _ => Err(format!("unknown setup item {what}")),
    }
}

/// Removes BC Agents' own Node and the agents installed with it (`bca node remove`); the UI asks first.
pub fn setup_node_remove() -> Result<Option<String>, String> {
    bca::node_runtime::remove(&bca::node_runtime::Layout::current())
}

fn run(command: &mut Command) -> Result<(), String> {
    let out = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_come_from_the_agent_table() {
        let mut found = bca::clis::detect_with("/nonexistent-bca-path", &[]);
        let claude = found.iter_mut().find(|a| a.kind == "claude").unwrap();
        claude.install_command = Some("curl -fsSL https://claude.ai/install.sh | bash".into());
        assert_eq!(terminal_command(&found, "claude", "install", "/s", false).as_deref(), Some("curl -fsSL https://claude.ai/install.sh | bash"));
        assert_eq!(terminal_command(&found, "claude", "login", "/s", false).as_deref(), Some("claude auth login"));
        assert_eq!(terminal_command(&found, "kimi", "install", "/s", false), None);
        assert_eq!(terminal_command(&found, "nobody", "install", "/s", false), None);
        assert_eq!(terminal_command(&found, "claude", "rm -rf", "/s", false), None);
        assert_eq!(terminal_command(&found, "", "browser", "/a b/bca", false).as_deref(), Some("'/a b/bca' browser install"));
        if !cfg!(windows) {
            assert_eq!(exit_on_success("a; b"), "( a; b ) && exit");
        }
        // Without Node, the browser runtime gets BC Agents' own first; Node itself is installed and updated by the CLI.
        assert_eq!(terminal_command(&found, "", "browser", "/s", true).as_deref(), Some("'/s' node install && '/s' browser install"));
        assert_eq!(terminal_command(&found, "", "node", "/s", true).as_deref(), Some("'/s' node install"));
        assert_eq!(terminal_command(&found, "", "node-update", "/s", false).as_deref(), Some("'/s' node update"));
    }

    #[test]
    fn computer_use_state_comes_from_the_doctor() {
        use serde_json::json;
        assert_eq!(computer_state(&json!({"ok": true, "result": {"installed": true}})), "ready");
        assert_eq!(computer_state(&json!({"ok": false, "result": {"installed": true}})), "permissions");
        assert_eq!(computer_state(&json!({"ok": false, "result": {"installed": false, "nextStep": "Run bca computer install"}})), "install");
        assert_eq!(computer_state(&json!({"ok": false, "result": {"installed": false, "nextStep": "Build the helper"}})), "missing");
    }

    #[test]
    fn a_tab_is_idle_when_its_shell_holds_the_foreground() {
        assert_eq!(shell_idle("91308\n", "91308\n"), Some(true));
        assert_eq!(shell_idle("91308", " 91353"), Some(false));
        assert_eq!(shell_idle("91308", ""), None);
    }

    /// The real thing: a shell in a tmux pane, while a typed pipeline runs and after it exits.
    #[test]
    #[cfg_attr(windows, ignore = "drives a POSIX shell in tmux")]
    fn a_pane_shell_is_idle_only_between_commands() {
        let tmux = bca::tmux::find_tmux_bin();
        let socket = format!("bca-idle-{}", std::process::id());
        let t = |args: &[&str]| {
            bca::platform::command(&tmux).arg("-L").arg(&socket).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        if !t(&["new-session", "-d", "-s", "p", "/bin/sh"]).is_ok_and(|_| t(&["has-session", "-t", "p"]).is_ok()) {
            return; // no tmux here
        }
        let idle = || {
            let pid = t(&["display-message", "-p", "-t", "p", "#{pane_pid}"]).unwrap_or_default();
            let out = bca::platform::command("ps").args(["-o", "tpgid=", "-p", &pid]).output().unwrap();
            shell_idle(&pid, &String::from_utf8_lossy(&out.stdout))
        };
        let wait_for = |want: bool| {
            (0..100).any(|_| {
                let hit = idle() == Some(want);
                if !hit {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                hit
            })
        };
        assert!(wait_for(true));
        t(&["send-keys", "-t", "p", "sleep 2 | cat", "Enter"]).unwrap();
        let busy = wait_for(false);
        let back = wait_for(true);
        let _ = t(&["kill-server"]);
        assert!(busy && back);
    }
}
