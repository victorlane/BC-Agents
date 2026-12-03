//! One foreground gateway belongs to one user launchd job. Login startup is optional.
use std::path::PathBuf;

fn label() -> String {
    std::env::var("BCA_REMOTE_LAUNCH_LABEL").unwrap_or_else(|_| {
        default_label(&super::home(), &bca::platform::home_dir())
    })
}
fn default_label(directory: &std::path::Path, user_home: &std::path::Path) -> String {
    if directory == user_home.join(".bca/remote") {
        return "eu.bmlabs.bcagents.remote".into();
    }
    // A test/custom data directory must never unload the normal user's job.
    let suffix = directory
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    format!("eu.bmlabs.bcagents.remote.{suffix:016x}")
}
#[cfg_attr(windows, allow(dead_code))]
fn login_file() -> PathBuf {
    let directory = std::env::var_os("BCA_REMOTE_LAUNCH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/LaunchAgents")
        });
    directory.join(format!("{}.plist", label()))
}
pub(crate) fn autostart() -> bool {
    #[cfg(windows)]
    return windows::run_value().is_some();
    #[cfg(not(windows))]
    login_file().is_file()
}

#[cfg(target_os = "macos")]
fn domain() -> super::Result<String> {
    let out = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("Cannot read the current system user".into());
    }
    Ok(format!(
        "gui/{}",
        String::from_utf8_lossy(&out.stdout).trim()
    ))
}

pub(crate) fn loaded() -> super::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/bin/launchctl")
            .args(["print", &format!("{}/{}", domain()?, label())])
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(true);
        }
        let error = String::from_utf8_lossy(&out.stderr);
        if error.contains("Could not find service") {
            return Ok(false);
        }
        Err(format!("Cannot read the remote background job: {}", error.trim()))
    }
    // Windows: the launcher (`windows::launch`) runs exactly while the gateway it keeps does.
    #[cfg(windows)]
    {
        Ok(super::running().is_ok())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Ok(false)
    }
}

#[cfg(target_os = "macos")]
fn write_job(path: &std::path::Path) -> super::Result<()> {
    use serde_json::json;
    use std::{
        collections::BTreeMap,
        io::Write,
        process::{Command, Stdio},
    };
    let mut environment: BTreeMap<String, String> = [
        "HOME",
        "PATH",
        "LANG",
        "BCA_HOME",
        "BCA_SOCKET",
        "BCA_APP_BCA",
        "BCA_TMUX_BIN",
    ]
    .into_iter()
    .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
    .collect();
    environment.insert(
        "BCA_REMOTE_HOME".into(),
        super::home().to_string_lossy().into_owned(),
    );
    let (port, web) = managed_options()?;
    let job = json!({"Label":label(),"ProgramArguments":[std::env::current_exe().map_err(|e| e.to_string())?,
        "serve","--port",port.to_string(),"--web-root",web],
        "EnvironmentVariables":environment,"RunAtLoad":true,"KeepAlive":{"SuccessfulExit":false},
        "ThrottleInterval":5,"StandardOutPath":super::home().join("server.log"),
        "StandardErrorPath":super::home().join("server.log")});
    let mut child = Command::new("/usr/bin/plutil")
        .args(["-convert", "xml1", "-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&job).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("Cannot write the remote background job".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    super::private_write(path, &out.stdout)
}

#[cfg(any(target_os = "macos", windows))]
fn managed_options() -> super::Result<(u16, PathBuf)> {
    // The app passes both; a restart from a terminal (`bca remote expose …`) has neither and reuses what the
    // managed gateway last ran with, so it does not lose the app's web pages.
    let last: Option<(String, String)> = std::fs::read(super::home().join("managed.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let port = std::env::var("BCA_REMOTE_PORT").ok().or_else(|| last.as_ref().map(|l| l.0.clone())).unwrap_or_else(|| "3842".into());
    let web = std::env::var_os("BCA_REMOTE_WEB")
        .map(PathBuf::from)
        .or_else(|| last.as_ref().map(|l| PathBuf::from(&l.1)))
        .unwrap_or_else(|| super::home().join("web"));
    let options = super::options(&["--port".into(), port, "--web-root".into(), web.to_string_lossy().into_owned()])?;
    let _ = super::private_write(&super::home().join("managed.json"), &serde_json::to_vec(&(options.0.to_string(), options.1.to_string_lossy())).unwrap_or_default());
    Ok(options)
}

pub(crate) fn start() -> super::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::{
            fs::OpenOptions,
            os::unix::fs::OpenOptionsExt,
            process::Command,
            time::{Duration, Instant},
        };
        // Validate the release before stopping an older gateway.
        managed_options()?;
        stop(false)?;
        super::private_dir(&super::home())?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(super::home().join("server.log"))
            .map_err(|e| e.to_string())?;
        let path = if autostart() {
            login_file()
        } else {
            super::home().join("launch.plist")
        };
        write_job(&path)?;
        let out = Command::new("/bin/launchctl")
            .args(["bootstrap", &domain()?])
            .arg(path)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("Cannot start the remote background job: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if super::running().is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("The remote service has not started yet; check the remote log and try again".into())
    }
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        managed_options()?;
        stop(false)?;
        super::private_dir(&super::home())?;
        let job = windows::write_job()?;
        windows::spawn_launcher(&job)?;
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if super::running().is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("The remote service has not started yet; check the remote log and try again".into())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Err("The desktop remote host runs on macOS and Windows for now".into())
    }
}

pub(crate) fn set_autostart(enabled: bool) -> super::Result<()> {
    if enabled {
        if super::running().is_err() || !loaded()? {
            return Err("Turn on the remote service in BC Agents first".into());
        }
        #[cfg(target_os = "macos")]
        write_job(&login_file())?;
        #[cfg(windows)]
        windows::set_run_value(&windows::write_job()?)?;
    } else {
        remove_login()?;
    }
    Ok(())
}
fn remove_login() -> super::Result<()> {
    #[cfg(windows)]
    return windows::remove_run_value();
    #[cfg(not(windows))]
    match std::fs::remove_file(login_file()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Cannot turn off starting the remote at login: {e}")),
    }
}

pub(crate) fn stop(remove_autostart: bool) -> super::Result<()> {
    if remove_autostart {
        remove_login()?;
    }
    #[cfg(target_os = "macos")]
    if loaded()? {
        let out = std::process::Command::new("/bin/launchctl")
            .args(["bootout", &format!("{}/{}", domain()?, label())])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("Cannot stop the remote background job: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    if super::running().is_ok() {
        super::stop_service()?;
    }
    Ok(())
}

/// Windows has no launchd. The managed gateway is kept by a small launcher (`bca-remote launch <launch.json>`) that
/// applies the saved environment, runs `serve` without a console window and starts it again when it fails, as
/// launchd's KeepAlive does on a Mac; a clean stop (`/internal/stop`) ends both. Starting at login is a value under
/// HKCU's `Run` key that starts the launcher through `conhost.exe --headless`, so no console window opens.
#[cfg(windows)]
pub(crate) mod windows {
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    /// Windows' process-creation flags for a launcher with no console of its own.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// What the launcher runs: the environment to add and `serve`'s arguments.
    #[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Job {
        pub env: BTreeMap<String, String>,
        pub args: Vec<String>,
    }

    fn job_path() -> PathBuf {
        super::super::home().join("launch.json")
    }

    /// The key the login value lives under; `BCA_REMOTE_RUN_KEY` replaces it (tests).
    fn run_key() -> String {
        std::env::var("BCA_REMOTE_RUN_KEY").ok().filter(|k| !k.is_empty()).unwrap_or_else(|| RUN_KEY.to_string())
    }

    /// Saves `launch.json` from this process's environment and the managed options; returns its path.
    pub fn write_job() -> super::super::Result<PathBuf> {
        let mut env: BTreeMap<String, String> = ["PATH", "LANG", "BCA_HOME", "BCA_SOCKET", "BCA_APP_BCA", "BCA_TMUX_BIN", "BCA_TMUX"]
            .into_iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
            .collect();
        env.insert("BCA_REMOTE_HOME".into(), super::super::home().to_string_lossy().into_owned());
        let (port, web) = super::managed_options()?;
        let job = Job { env, args: vec!["serve".into(), "--port".into(), port.to_string(), "--web-root".into(), web.to_string_lossy().into_owned()] };
        let path = job_path();
        super::super::private_dir(&super::super::home())?;
        super::super::private_write(&path, &serde_json::to_vec_pretty(&job).map_err(|e| e.to_string())?)?;
        Ok(path)
    }

    /// Makes this process's standard handles non-inheritable. Windows hands every inheritable handle to a child,
    /// so a long-lived child would otherwise hold the pipe someone reads this process's output from (the app's
    /// `manage` call, `bca remote start | …`) and that reader would never see it end.
    pub fn keep_std_handles() {
        use ::windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
        use ::windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: changes only the inherit flag of this process's own standard handles.
            unsafe {
                if let Ok(handle) = GetStdHandle(which)
                    && !handle.is_invalid()
                {
                    let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
                }
            }
        }
    }

    /// Starts the launcher on `job`, detached and windowless.
    pub fn spawn_launcher(job: &Path) -> super::super::Result<()> {
        use std::os::windows::process::CommandExt;
        keep_std_handles();
        Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg("launch")
            .arg(job)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
            .spawn()
            .map(drop)
            .map_err(|e| format!("Cannot start the remote service: {e}"))
    }

    /// `bca-remote launch <job>`: keeps `serve` running until it stops cleanly. A gateway that fails is started
    /// again after a pause, as launchd's ThrottleInterval does; one that fails right away five times in a row is
    /// left stopped (its log says why).
    pub fn launch(job: &Path) -> super::super::Result<()> {
        use std::os::windows::process::CommandExt;
        use std::time::{Duration, Instant};
        let job: Job = serde_json::from_slice(&std::fs::read(job).map_err(|e| format!("Cannot read {}: {e}", job.display()))?)
            .map_err(|e| format!("{} is damaged: {e}", job.display()))?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut quick_failures = 0;
        loop {
            let home = job.env.get("BCA_REMOTE_HOME").map(PathBuf::from).unwrap_or_else(super::super::home);
            let log = super::super::private_options().append(true).create(true).open(home.join("server.log")).map_err(|e| e.to_string())?;
            let began = Instant::now();
            let status = Command::new(&exe)
                .args(&job.args)
                .envs(&job.env)
                .stdin(std::process::Stdio::null())
                .stdout(log.try_clone().map_err(|e| e.to_string())?)
                .stderr(log)
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| format!("Cannot run the remote gateway: {e}"))?;
            if status.success() {
                return Ok(());
            }
            quick_failures = if began.elapsed() < Duration::from_secs(10) { quick_failures + 1 } else { 0 };
            if quick_failures >= 5 {
                return Err("The remote gateway keeps failing at start; see server.log".into());
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    /// The login command: the launcher on `job` inside a console with no window.
    pub fn run_command(exe: &Path, job: &Path) -> String {
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        format!("\"{}\" --headless \"{}\" launch \"{}\"", system.join("System32").join("conhost.exe").display(), exe.display(), job.display())
    }

    fn reg(args: &[&str]) -> std::io::Result<std::process::Output> {
        bca::platform::command("reg").args(args).output()
    }

    /// This gateway's login value, when there is one.
    pub fn run_value() -> Option<String> {
        let out = reg(&["query", &run_key(), "/v", &super::label()]).ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().find_map(|line| line.split_once("REG_SZ").map(|(_, value)| value.trim().to_string()))
    }

    pub fn set_run_value(job: &Path) -> super::super::Result<()> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let out = reg(&["add", &run_key(), "/v", &super::label(), "/t", "REG_SZ", "/d", &run_command(&exe, job), "/f"])
            .map_err(|e| format!("Cannot run reg: {e}"))?;
        if !out.status.success() {
            return Err(format!("Cannot turn on starting the remote at login: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(())
    }

    pub fn remove_run_value() -> super::super::Result<()> {
        if run_value().is_none() {
            return Ok(());
        }
        let out = reg(&["delete", &run_key(), "/v", &super::label(), "/f"]).map_err(|e| format!("Cannot run reg: {e}"))?;
        if !out.status.success() {
            return Err(format!("Cannot turn off starting the remote at login: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_login_command_runs_the_launcher_without_a_window() {
            let cmd = run_command(Path::new(r"C:\BC Agents\remote\bca-remote.exe"), Path::new(r"C:\Users\me\.bca\remote\launch.json"));
            assert!(cmd.ends_with(r#"conhost.exe" --headless "C:\BC Agents\remote\bca-remote.exe" launch "C:\Users\me\.bca\remote\launch.json""#), "{cmd}");
        }

        /// The value round-trips through reg.exe under a test key (never the real Run key).
        #[test]
        fn the_login_value_is_added_read_and_removed() {
            let key = format!(r"HKCU\Software\BCAgentsTest\Run{}", std::process::id());
            // SAFETY: this test is the only one that reads these variables.
            unsafe {
                std::env::set_var("BCA_REMOTE_RUN_KEY", &key);
                std::env::set_var("BCA_REMOTE_LAUNCH_LABEL", "bca-remote-test");
            }
            let job = Path::new(r"C:\x y\launch.json");
            assert_eq!(run_value(), None);
            set_run_value(job).unwrap();
            let value = run_value().unwrap();
            assert!(value.contains("--headless") && value.ends_with(r#"launch "C:\x y\launch.json""#), "{value}");
            remove_run_value().unwrap();
            assert_eq!(run_value(), None);
            remove_run_value().unwrap();
            let _ = reg(&["delete", r"HKCU\Software\BCAgentsTest", "/f"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_remote_home_cannot_target_the_normal_login_job() {
        let user_home = std::path::Path::new("/Users/test");
        let normal = default_label(&user_home.join(".bca/remote"), user_home);
        assert_eq!(normal, "eu.bmlabs.bcagents.remote");
        assert_ne!(
            default_label(std::path::Path::new("/tmp/remote-fixture"), user_home),
            normal
        );
        assert_ne!(
            default_label(std::path::Path::new("/tmp/remote-a"), user_home),
            default_label(std::path::Path::new("/tmp/remote-b"), user_home)
        );
    }
}
