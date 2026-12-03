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
    let paths: BTreeSet<_> = tasks.tasks.into_iter().map(|t| t.project).chain(agent_dirs).chain(prepared(home))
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

/// The folders `prepare` made for projects from other machines (`prepared-projects.json` in the BC Agents home).
fn prepared(home: &Path) -> Vec<String> {
    std::fs::read(home.join(PREPARED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

const PREPARED: &str = "prepared-projects.json";

fn remember(home: &Path, path: &Path) -> super::Result<()> {
    let mut list = prepared(home);
    let path = path.to_string_lossy().into_owned();
    if !list.contains(&path) {
        list.push(path);
        std::fs::write(home.join(PREPARED), serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A folder name from another machine's project name: letters, digits, `-`, `_`, `.` and spaces only.
fn folder_name(name: &str) -> Option<String> {
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') { c } else { '-' }).collect();
    let clean = clean.trim().trim_matches('.').to_string();
    (!clean.is_empty() && clean.chars().count() <= 100).then_some(clean)
}

/// A folder here for a project another machine has: `~/Projects/<name>` (or `<name>-2`, … when that is taken by
/// something else), cloned from `origin` when given (on `branch` when it exists there), else empty for the files
/// `upload` brings. A folder prepared before for the same project is used again. Returns the path and whether it
/// was cloned (false: the files are expected through `upload`).
pub(crate) fn prepare(name: &str, origin: Option<&str>, branch: Option<&str>) -> super::Result<(String, bool)> {
    let _held = CREATION.lock().map_err(|_| "The remote's session service needs a restart")?;
    let base = folder_name(name).ok_or("Invalid project name")?;
    if let Some(o) = origin {
        if o.starts_with('-') || o.chars().any(char::is_control) {
            return Err("Invalid repository address".into());
        }
    }
    let home = agent::bca_home();
    let root = bca::platform::home_dir().join("Projects");
    std::fs::create_dir_all(&root).map_err(|e| format!("Cannot make {}: {e}", root.display()))?;
    for n in 1..100 {
        let dir = root.join(if n == 1 { base.clone() } else { format!("{base}-{n}") });
        if dir.exists() {
            let ours = prepared(&home).iter().any(|p| Path::new(p) == dir);
            let same = origin.is_some() && super::session_creation::origin(&dir).as_deref() == origin;
            if same || (ours && origin.is_none()) {
                return Ok((dir.to_string_lossy().into_owned(), same));
            }
            continue;
        }
        let cloned = match origin {
            Some(url) => {
                let mut git = std::process::Command::new("git");
                git.arg("clone").arg("--quiet");
                if let Some(b) = branch.filter(|b| !b.starts_with('-') && !b.is_empty()) {
                    git.args(["--branch", b]);
                }
                let out = git.arg("--").arg(url).arg(&dir).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("Cannot run git: {e}"))?;
                if !out.status.success() && branch.is_some() {
                    // The branch may exist only on the other machine: the default branch, then.
                    let _ = std::fs::remove_dir_all(&dir);
                    let again = std::process::Command::new("git").args(["clone", "--quiet", "--"]).arg(url).arg(&dir).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("Cannot run git: {e}"))?;
                    again.status.success()
                } else {
                    out.status.success()
                }
            }
            None => false,
        };
        if !cloned {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot make {}: {e}", dir.display()))?;
        }
        let dir = bca::platform::canonicalize(&dir).map_err(|e| e.to_string())?;
        remember(&home, &dir)?;
        return Ok((dir.to_string_lossy().into_owned(), cloned));
    }
    Err("No free folder name for this project".into())
}

/// `tar`: on Windows the system's own (bsdtar, in System32), not one a Git or MSYS install may put first on the PATH,
/// which reads `C:\…` as a remote host.
pub(crate) fn tar() -> std::process::Command {
    #[cfg(windows)]
    {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("System32").join("tar.exe");
        if system.is_file() {
            return std::process::Command::new(system);
        }
    }
    std::process::Command::new("tar")
}

/// The largest archive `upload` takes.
const UPLOAD_LIMIT: u64 = 1024 * 1024 * 1024;

/// Part `part` of a tar archive for the folder `path` (one `prepare` made); after the last (`more` false), it is
/// unpacked there and removed.
pub(crate) fn upload(path: &str, part: u32, more: bool, bytes: &[u8]) -> super::Result<()> {
    let home = agent::bca_home();
    if !prepared(&home).iter().any(|p| p == path) {
        return Err("Upload only into a folder prepared for it".into());
    }
    let dir = Path::new(path);
    let archive = home.join("uploads").join(format!("{:x}.tar", {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        h.finish()
    }));
    std::fs::create_dir_all(archive.parent().unwrap()).map_err(|e| e.to_string())?;
    let mut file = if part == 0 {
        std::fs::File::create(&archive)
    } else {
        std::fs::OpenOptions::new().append(true).open(&archive)
    }
    .map_err(|e| format!("Cannot write the upload: {e}"))?;
    use std::io::Write;
    file.write_all(bytes).map_err(|e| format!("Cannot write the upload: {e}"))?;
    drop(file);
    if std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0) > UPLOAD_LIMIT {
        let _ = std::fs::remove_file(&archive);
        return Err("The project is too large to copy".into());
    }
    if more {
        return Ok(());
    }
    let out = tar().arg("-xf").arg(&archive).arg("-C").arg(dir).output().map_err(|e| format!("Cannot run tar: {e}"));
    let _ = std::fs::remove_file(&archive);
    let out = out?;
    if !out.status.success() {
        return Err(format!("Unpacking failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

pub(crate) fn create(project: &str, kind: &str) -> super::Result<String> {
    let _held = CREATION.lock().map_err(|_| "The remote's session service needs a restart")?;
    let values = catalog()?;
    let made_here = prepared(&agent::bca_home()).iter().any(|p| p == project) && Path::new(project).is_dir();
    if !made_here && !values.projects.iter().any(|p| p.path == project) {
        return Err("Choose a project the remote has registered and that still exists".into());
    }
    if !values.agents.iter().any(|a| a.kind == kind && a.installed) {
        return Err("The chosen agent is not installed on the remote; install it first".into());
    }
    let user_home = bca::platform::home_dir();
    // The `bca` shipped beside this gateway (`<install>/remote/bca-remote` → `<install>/bin/bca`), else Cargo's.
    let shipped = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.parent()?.join("bin").join(format!("bca{}", std::env::consts::EXE_SUFFIX)))).filter(|p| p.is_file());
    let config = app_session::Config {
        home: agent::bca_home(),
        socket: Tmux::from_env().socket,
        bca_bin: std::env::var("BCA_APP_BCA").ok().filter(|v| !v.is_empty())
            .or_else(|| shipped.map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_else(|| user_home.join(".cargo").join("bin").join(format!("bca{}", std::env::consts::EXE_SUFFIX)).to_string_lossy().into_owned()),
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
