//! Create registered desktop sessions through an approved device's encrypted channel.
use serde::{Deserialize, Serialize};
use bca::{agent, app_session, app_statusline, tmux::Tmux};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static CREATION: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
pub(crate) struct Project {
    path: String,
    name: String,
    /// Its repository's `origin`, so another machine can find its own checkout of the same project.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
}

/// `git remote get-url origin` in `path`, if it is a repository with one.
fn origin(path: &Path) -> Option<String> {
    std::process::Command::new("git").args(["remote", "get-url", "origin"]).current_dir(path).output().ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|o| !o.is_empty())
}

#[derive(Serialize)]
pub(crate) struct AgentChoice {
    kind: &'static str,
    name: &'static str,
    installed: bool,
}

#[derive(Serialize)]
pub(crate) struct Catalog {
    projects: Vec<Project>,
    agents: Vec<AgentChoice>,
}

#[derive(Deserialize, Default)]
struct Tasks {
    #[serde(default)]
    tasks: Vec<TaskProject>,
}
#[derive(Deserialize)]
struct TaskProject {
    project: String,
}

fn projects(home: &Path, agent_dirs: impl Iterator<Item = String>) -> super::Result<Vec<Project>> {
    let tasks: Tasks = match std::fs::read(home.join("tasks.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("Cannot read the remote's project records: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Tasks::default(),
        Err(e) => return Err(format!("Cannot read the remote's project records: {e}")),
    };
    let paths: BTreeSet<_> = tasks.tasks.into_iter().map(|t| t.project).chain(agent_dirs)
        .filter(|path| Path::new(path).is_absolute())
        .filter_map(|path| Path::new(&path).canonicalize().ok())
        .filter(|path| path.is_dir())
        .collect();
    Ok(paths.into_iter().map(|path| Project {
        name: path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        origin: origin(&path),
        path: path.to_string_lossy().into_owned(),
    }).collect())
}

/// Whether `command` is an executable on the PATH. Windows has no execute bit: there it is `command` with one of
/// the PATHEXT endings (npm installs agent CLIs as `.cmd`).
fn installed(command: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|dir| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(dir.join(command)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(windows)]
        {
            let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            exts.split(';').filter(|e| !e.is_empty()).any(|ext| dir.join(format!("{command}{}", ext.to_ascii_lowercase())).is_file())
        }
    })
}

pub(crate) fn catalog() -> super::Result<Catalog> {
    let (agents, _) = agent::list();
    Ok(Catalog {
        projects: projects(&agent::bca_home(), agents.into_iter().map(|a| a.cwd))?,
        agents: [("claude", "Claude"), ("codex", "Codex")].into_iter().map(|(kind, name)| {
            AgentChoice {kind, name, installed: installed(kind)}
        }).collect(),
    })
}

pub(crate) fn create(project: &str, kind: &str) -> super::Result<String> {
    let _held = CREATION.lock().map_err(|_| "The remote's session service needs a restart")?;
    let values = catalog()?;
    if !values.projects.iter().any(|p| p.path == project) {
        return Err("Choose a project the remote has registered and that still exists".into());
    }
    if !values.agents.iter().any(|a| a.kind == kind && a.installed) {
        return Err("The chosen agent is not installed on the remote; install it first".into());
    }
    let user_home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = app_session::Config {
        home: agent::bca_home(),
        socket: Tmux::from_env().socket,
        bca_bin: std::env::var("BCA_APP_BCA").ok().filter(|v| !v.is_empty())
            .unwrap_or_else(|| user_home.join(".cargo/bin/bca").to_string_lossy().into_owned()),
        user_statusline: app_statusline::user_command_from_file(&user_home.join(".claude/settings.json")),
    };
    app_session::create_agent(&config, kind, project, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_uses_registered_existing_directories_and_preserves_corrupt_file_errors() {
        let home = std::env::temp_dir().join(format!("bca-projects-{}", std::process::id()));
        std::fs::create_dir_all(home.join("中文 project")).unwrap();
        let project = home.join("中文 project").canonicalize().unwrap().to_string_lossy().into_owned();
        std::fs::write(home.join("tasks.json"), serde_json::json!({"tasks":[
            {"project":project}, {"project":home.join("missing")}, {"project":"relative"}
        ]}).to_string()).unwrap();
        let result = projects(&home, vec![project.clone()].into_iter()).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, project);
        assert_eq!(result[0].name, "中文 project");
        std::fs::write(home.join("tasks.json"), "broken").unwrap();
        assert!(projects(&home, std::iter::empty()).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }
}
