//! The agent CLIs on this Mac, for the new-agent picker and the first-run screen (see `bca::clis`).
//!
//! At start the PATH is the user's login-shell PATH from last time (cached in `<home>/shell-path`), then the PATH
//! the app was given, then the common install folders. A thread asks the login shell again; when it answers, the
//! cache and the sessions' PATH are updated and the page gets a fresh `clis` event.

use bca::platform::Canonical;
use serde::Serialize;
use bca::clis::{self, Found};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

const CACHE: &str = "shell-path";
/// Long enough for rc files that load nvm, conda and the like.
const SHELL_TIMEOUT: Duration = Duration::from_secs(10);

/// The login shell answered during this run.
static SHELL_READ: AtomicBool = AtomicBool::new(false);

#[derive(Serialize, Debug, Clone)]
pub struct Report {
    pub agents: Vec<Found>,
    /// BC Agents runs every conversation in tmux; `None` when it is missing.
    pub tmux: Option<String>,
    /// That tmux is the one shipped inside BC Agents.app.
    pub tmux_bundled: bool,
    /// `npm`, which most agents' one-line installers need; `None` when Node is not installed.
    pub npm: Option<String>,
    /// The login shell's PATH was read this run (else it is last run's, or only the usual folders).
    pub shell_read: bool,
    /// BC Agents' own Node (`bca::node_runtime`): whether it can be downloaded here, its version, its agents.
    pub node: bca::node_runtime::Status,
}

pub fn cached_shell_path(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join(CACHE)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The PATH for the app and its sessions: login shell (cached), inherited, then the usual install folders.
pub fn startup_path(cached_shell: Option<&str>, inherited: &str, user_home: &str) -> String {
    clis::merge_paths(&[cached_shell.unwrap_or(""), inherited, &clis::fallback_dirs(user_home).join(&bca::platform::PATH_SEP.to_string())])
}

fn current_path() -> String {
    clis::agent_path().or_else(|| std::env::var("PATH").ok()).unwrap_or_default()
}

pub fn report() -> Report {
    let path = current_path();
    let tmux = Some(bca::tmux::find_tmux_bin())
        .filter(|p| p.is_absolute() && clis::is_executable(p))
        .or_else(|| clis::find_program(&path, &["tmux"]));
    let tmux_bundled = tmux.as_ref().is_some_and(|t| Some(t.canonical().unwrap_or_else(|_| t.clone())) == bca::tmux::bundled_tmux());
    let tmux = tmux.map(|p| p.to_string_lossy().into_owned());
    let npm = clis::find_program(&path, &["npm"]).map(|p| p.to_string_lossy().into_owned());
    let user_home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let (users, warnings) = bca::user_agents::load();
    for warning in &warnings {
        eprintln!("bca-app: {warning}");
    }
    let mut agents = clis::detect_with(&path, &users);
    with_sign_in(&mut agents, |kind| clis::signed_in(kind, &user_home, |key| std::env::var(key).ok()));
    let node = bca::node_runtime::status(&bca::node_runtime::Layout::for_home(&user_home));
    Report { agents, tmux, tmux_bundled, npm, shell_read: SHELL_READ.load(Ordering::Relaxed), node }
}

/// Fills in `signed_in` for the installed agents (for the setup checklist); a missing agent has nothing to sign in.
fn with_sign_in(agents: &mut [Found], check: impl Fn(&str) -> Option<bool>) {
    for agent in agents.iter_mut().filter(|a| a.path.is_some()) {
        agent.signed_in = check(&agent.kind);
    }
}

/// Whether `kind`'s CLI was found, as `isInstalled` in models.ts reads the report: an agent the list does not know
/// about counts as installed.
pub fn is_installed(found: &[Found], kind: &str) -> bool {
    found.iter().find(|f| f.kind == kind).is_none_or(|f| f.path.is_some())
}

/// Whether `kind`'s CLI is on the PATH the app gives its sessions now. Only file checks, like `clis_detect`.
pub fn installed(kind: &str) -> bool {
    is_installed(&clis::detect(&current_path()), kind)
}

/// Asks the login shell for its PATH off the main thread; see the module comment.
pub fn spawn_shell_read(app: AppHandle, home: PathBuf) {
    std::thread::spawn(move || {
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
        let Some(fresh) = clis::login_shell_path(&shell, SHELL_TIMEOUT) else {
            let source = if cfg!(windows) { "the registry".to_string() } else { shell };
            eprintln!("bca-app: {source} did not tell its PATH; using the usual install folders");
            return;
        };
        if let Err(e) = crate::config::write_atomic(&home.join(CACHE), &fresh) {
            eprintln!("bca-app: saving the shell PATH failed: {e}");
        }
        clis::set_agent_path(&clis::merge_paths(&[&fresh, &current_path()]));
        SHELL_READ.store(true, Ordering::Relaxed);
        if let Err(e) = app.emit("clis", report()) {
            eprintln!("bca-app: emit clis failed: {e}");
        }
    });
}

/// Which agents are installed, and tmux. Only file checks: nothing is started.
#[tauri::command]
pub fn clis_detect() -> Report {
    report()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]

    #[cfg_attr(windows, ignore = "POSIX PATH lists and macOS install folders")]
    fn the_shell_path_comes_first_then_inherited_then_the_usual_folders() {
        let got = startup_path(Some("/Users/e/.nvm/versions/node/v22.0.0/bin:/usr/bin"), "/usr/bin:/bin", "/Users/e");
        assert!(got.starts_with("/Users/e/.nvm/versions/node/v22.0.0/bin:/usr/bin:/bin:/Users/e/.kimi-code/bin:/Users/e/.local/bin:"), "{got}");
        assert!(got.contains(":/opt/homebrew/bin:") && got.contains(":/Users/e/.bun/bin"), "{got}");
        // BC Agents' own Node and the agents installed with it are last: the user's own always win.
        assert!(got.ends_with(":/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin"), "{got}");
    }

    #[test]
    fn only_a_known_agent_without_a_path_counts_as_missing() {
        let found = |kind: &str, path: Option<&str>| Found {
            kind: kind.into(),
            name: kind.into(),
            path: path.map(Into::into),
            install_url: String::new(),
            install_command: None,
            login_command: None,
            signed_in: None,
            source: "built-in".into(),
            hooks: "none".into(),
            extra: false,
        };
        let report = [found("claude", Some("/bin/claude")), found("antigravity", None)];
        assert!(is_installed(&report, "claude"));
        assert!(!is_installed(&report, "antigravity"));
        assert!(is_installed(&report, "unknown"));
    }

    #[test]
    fn sign_in_is_checked_only_for_installed_agents() {
        let mut agents = bca::clis::detect("/nonexistent-bca-path");
        agents[1].path = Some("/bin/codex".into());
        with_sign_in(&mut agents, |kind| Some(kind == "codex"));
        assert_eq!(agents[1].signed_in, Some(true));
        assert!(agents.iter().enumerate().all(|(i, a)| i == 1 || a.signed_in.is_none()));
    }

    #[test]

    #[cfg_attr(windows, ignore = "POSIX PATH lists and macOS install folders")]
    fn without_a_cached_shell_path_the_inherited_one_leads() {
        assert!(startup_path(None, "/usr/bin:/bin", "/Users/e").starts_with("/usr/bin:/bin:/Users/e/.kimi-code/bin:"));
    }
}
