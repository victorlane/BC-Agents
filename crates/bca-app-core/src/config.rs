//! Where the app keeps its state and which tmux server it talks to.
//!
//! The terminal edition uses socket `bca` and `~/.bca/agents`; the app must never touch those,
//! so it has its own defaults, each overridable (tests use a temp home and socket `bca-app-dev`).

use std::path::{Path, PathBuf};

pub use bca::app_session::{Config, write_atomic};

pub fn resolve_home(app_home: Option<&str>, user_home: &str) -> PathBuf {
    match app_home.filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => PathBuf::from(user_home).join(".bca").join("app"),
    }
}

pub fn resolve_socket(app_socket: Option<&str>) -> String {
    app_socket.filter(|s| !s.is_empty()).unwrap_or("bca-app").to_string()
}

/// Reads the overrides and exports `BCA_HOME` / `BCA_SOCKET`, which the shared `bca` library reads for
/// its agent files and tmux calls. Must run first thing in `main`, before any thread exists. On Windows it first
/// sets `HOME` from `USERPROFILE` when missing (`bca::platform::ensure_home`).
pub fn init() -> Config {
    bca::platform::ensure_home();
    let var = |key: &str| std::env::var(key).ok();
    let user_home = var("HOME").unwrap_or_default();
    let home = resolve_home(var("BCA_APP_HOME").as_deref(), &user_home);
    let socket = resolve_socket(var("BCA_APP_SOCKET").as_deref());
    let user_statusline = crate::statusline::user_command_from_file(&Path::new(&user_home).join(".claude/settings.json"));
    // A Finder-launched app gets PATH=/usr/bin:/bin:/usr/sbin:/sbin, so `claude`/`codex` would not be found: the
    // login shell's PATH from last run and the usual install folders are added (see `clis`).
    let cached_shell = crate::clis::cached_shell_path(&home);
    let path = crate::clis::startup_path(cached_shell.as_deref(), &var("PATH").unwrap_or_default(), &user_home);
    // The bundle's resources are found from this executable's own path.
    let bundled = std::env::current_exe().ok().and_then(|exe| bundled_cli(&exe));
    let bca_bin = bca::clis::resolve_bca(var("BCA_APP_BCA").as_deref(), bundled.as_deref(), &user_home, &path)
        .unwrap_or_else(|| "bca".into());
    // Last on the agents' PATH, so a bare `bca` in their instructions runs even with no CLI installed elsewhere.
    let path = with_bundled_bin(&path, bundled.as_deref());
    bca::clis::set_agent_path(&path);
    // A Finder-launched app has no locale; without UTF-8 the agents mangle Chinese.
    let lang = var("LANG").filter(|l| l.contains("UTF-8")).unwrap_or_else(|| "en_US.UTF-8".to_string());
    // SAFETY: called at the top of main before any other thread is started.
    unsafe {
        std::env::set_var("BCA_HOME", &home);
        std::env::set_var("BCA_SOCKET", &socket);
        std::env::set_var("PATH", path);
        std::env::set_var("LANG", lang);
    }
    Config { home, socket, bca_bin, user_statusline }
}

/// The `bca` CLI inside the bundle (`Contents/Resources/bin/bca`) for an app executable at
/// `Contents/MacOS/<name>`; `None` when not running from a bundle (e.g. `cargo run`). It may not exist.
pub fn bundled_cli(exe: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        // The Windows installer puts resources beside the executable: `<install dir>\bin\bca.exe`.
        return Some(exe.parent()?.join("bin").join("bca.exe"));
    }
    let macos = exe.parent()?;
    (macos.file_name()? == "MacOS").then(|| macos.parent()).flatten().map(|contents| contents.join("Resources/bin/bca"))
}

/// `path` with the bundled CLI's folder appended when the CLI is there.
fn with_bundled_bin(path: &str, bundled: Option<&Path>) -> String {
    match bundled.filter(|b| bca::clis::is_executable(b)).and_then(Path::parent) {
        Some(dir) => bca::clis::merge_paths(&[path, &dir.to_string_lossy()]),
        None => path.to_string(),
    }
}

#[cfg(all(test, unix))] // Unix fixtures: fake sh agents, file modes
mod tests {
    use super::*;

    #[test]
    fn the_bundled_cli_sits_in_the_resources_of_the_running_bundle() {
        assert_eq!(
            bundled_cli(Path::new("/Applications/BC Agents.app/Contents/MacOS/bca-app")),
            Some(PathBuf::from("/Applications/BC Agents.app/Contents/Resources/bin/bca"))
        );
        assert_eq!(bundled_cli(Path::new("/repo/target/debug/bca-app")), None);
    }

    #[test]
    fn the_bundled_bin_folder_goes_last_on_the_path_only_when_the_cli_is_there() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("bca-app-bundled-{}", std::process::id()));
        let cli = root.join("Contents/Resources/bin/bca");
        assert_eq!(with_bundled_bin("/a:/b", Some(&cli)), "/a:/b");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(with_bundled_bin("/a:/b", Some(&cli)), format!("/a:/b:{}", cli.parent().unwrap().display()));
        assert_eq!(with_bundled_bin("/a:/b", None), "/a:/b");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn home_defaults_under_dot_bca_app_and_can_be_overridden() {
        assert_eq!(resolve_home(None, "/Users/e"), PathBuf::from("/Users/e/.bca/app"));
        assert_eq!(resolve_home(Some(""), "/Users/e"), PathBuf::from("/Users/e/.bca/app"));
        assert_eq!(resolve_home(Some("/tmp/x"), "/Users/e"), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn socket_defaults_to_bca_app_never_the_terminal_edition() {
        assert_eq!(resolve_socket(None), "bca-app");
        assert_eq!(resolve_socket(Some("")), "bca-app");
        assert_eq!(resolve_socket(Some("bca-app-dev")), "bca-app-dev");
    }
}

/// The id of the bundle this process runs from, read from the Info.plist beside the executable: a renamed copy has
/// a different id from the compiled-in one. `None` when not running from a bundle (e.g. `cargo run`).
pub fn running_bundle_id() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let plist = exe.parent()?.parent()?.join("Info.plist");
    if !plist.is_file() {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

/// the user's own app is "BC Agents"; any other bundle (the acceptance copy) says "BC Agents 测试" ("BC Agents Test" in English) in its window title and
/// sidebar, so the two cannot be mistaken for each other (11-08).
pub fn name_for(bundle_id: Option<&str>) -> &'static str {
    match bundle_id {
        None | Some("eu.bmlabs.bcagents") => "BC Agents",
        Some(_) => crate::tr("BC Agents 测试", "BC Agents Test"),
    }
}

pub fn app_name() -> &'static str {
    static NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    NAME.get_or_init(|| name_for(running_bundle_id().as_deref()))
}

#[cfg(test)]
mod name_tests {
    use super::name_for;

    #[test]
    fn only_the_real_bundle_is_plain_bca() {
        assert_eq!(name_for(Some("eu.bmlabs.bcagents")), "BC Agents");
        assert_eq!(name_for(None), "BC Agents");
        assert_eq!(name_for(Some("eu.bmlabs.bcagents.accept")), "BC Agents 测试");
    }
}
