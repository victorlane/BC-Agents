//! The remote gateway is a separate program, so the desktop and hooks do not load a web server. The release app
//! carries it (`BC Agents.app/Contents/Resources/remote/bca-remote`); a source install puts it in
//! `~/.bca/remote/bin` (scripts/install-remote.sh).

use crate::platform::Canonical;
use crate::agent::Res;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where to look for the gateway, in order: `BCA_REMOTE_BIN`; a source install in `~/.bca/remote/bin`; the copy
/// in the app this CLI belongs to (`Resources/bin/bca` next to `Resources/remote/bca-remote`); the app in
/// `~/Applications`.
fn candidates(env: Option<PathBuf>, home: &Path, exe: Option<&Path>) -> Vec<PathBuf> {
    let file = format!("bca-remote{}", std::env::consts::EXE_SUFFIX);
    let mut found: Vec<PathBuf> = env.into_iter().collect();
    found.push(home.join(".bca/remote/bin").join(&file));
    // Windows: `<install dir>\bin\bca.exe` next to `<install dir>\remote\bca-remote.exe`, the same layout.
    if let Some(resources) = exe.and_then(Path::parent).and_then(Path::parent) {
        found.push(resources.join("remote").join(&file));
    }
    if cfg!(target_os = "macos") {
        found.push(home.join("Applications/BC Agents.app/Contents/Resources/remote/bca-remote"));
    }
    // Windows: the installer's per-user folder, for a `bca` that came from elsewhere (cargo install).
    if cfg!(windows)
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        found.push(PathBuf::from(local).join("BC Agents").join("remote").join(&file));
    }
    found
}

pub fn run(args: &[String]) -> Res<()> {
    crate::bridge::default_to_app();
    let home = crate::platform::home_dir();
    // The real path: a `bca` on PATH is often a symlink to the one inside the app.
    let exe = crate::commands::bca_exe().ok();
    let binary = match std::env::var_os("BCA_REMOTE_BIN").map(PathBuf::from) {
        // A path set on purpose is used, or reported; never skipped for another.
        Some(set) if set.is_file() => set,
        Some(set) => {
            return Err(format!("BCA_REMOTE_BIN points at no remote gateway: {}. Correct the path, or unset it.", set.display()));
        }
        None => match candidates(None, &home, exe.as_deref()).into_iter().find(|p| p.is_file()) {
            Some(found) => found,
            None => {
                return Err("The remote gateway was not found. Use the release BC Agents app (it carries one), or run bash scripts/install-remote.sh in the BC Agents source."
                .into());
            }
        },
    };
    let args = with_web_root(&binary, args);
    Err(format!("Starting the remote gateway failed: {}", crate::platform::exec(Command::new(&binary).args(&args))))
}

/// `start` and `serve` of a gateway that has its web pages beside it (the app's `Resources/remote/web`) get
/// `--web-root` to them, unless one was given: the gateway's own default is under its state folder, which a fresh
/// install does not have.
fn with_web_root(binary: &Path, args: &[String]) -> Vec<String> {
    let mut args = args.to_vec();
    let serving = matches!(args.first().map(String::as_str), Some("start" | "serve"));
    // Beside the real file: an installed gateway may be a link to the app's (as on the Mac mini, 2026-11-30).
    let real = binary.canonical().unwrap_or_else(|_| binary.to_path_buf());
    let web = real.parent().map(|dir| dir.join("web"));
    if let Some(web) = web.filter(|w| serving && w.join("index.html").is_file())
        && !args.iter().any(|a| a == "--web-root" || a.starts_with("--web-root="))
    {
        args.push("--web-root".into());
        args.push(web.to_string_lossy().into_owned());
    }
    args
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;

    #[test]
    fn the_app_s_own_gateway_is_found_after_an_installed_one() {
        let home = Path::new("/Users/me");
        let exe = Path::new("/Users/me/Applications/BC Agents.app/Contents/Resources/bin/bca");
        let list = candidates(None, home, Some(exe));
        assert_eq!(list[0], home.join(".bca/remote/bin/bca-remote"));
        assert_eq!(list[1], PathBuf::from("/Users/me/Applications/BC Agents.app/Contents/Resources/remote/bca-remote"));
        let set = candidates(Some(PathBuf::from("/opt/gw")), home, Some(exe));
        assert_eq!(set[0], PathBuf::from("/opt/gw"));
    }

    #[test]
    fn the_gateway_s_own_web_pages_are_used_unless_given() {
        let dir = std::env::temp_dir().join(format!("bca-remote-web-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(dir.join("web/index.html"), "").unwrap();
        let gateway = dir.join("bca-remote");
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let web = dir.join("web").to_string_lossy().into_owned();
        assert_eq!(with_web_root(&gateway, &s(&["start"])), s(&["start", "--web-root", &web]));
        assert_eq!(with_web_root(&gateway, &s(&["serve", "--port", "1"])), s(&["serve", "--port", "1", "--web-root", &web]));
        assert_eq!(with_web_root(&gateway, &s(&["start", "--web-root", "/mine"])), s(&["start", "--web-root", "/mine"]));
        assert_eq!(with_web_root(&gateway, &s(&["agents"])), s(&["agents"]));
        assert_eq!(with_web_root(Path::new("/nowhere/bca-remote"), &s(&["start"])), s(&["start"]));
        // A linked gateway (~/.bca/remote/bin/bca-remote -> the app's) uses the web pages beside its target.
        let linked = dir.join("bin/bca-remote");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(&gateway, "").unwrap();
        std::os::unix::fs::symlink(&gateway, &linked).unwrap();
        let real_web = dir.canonical().unwrap().join("web").to_string_lossy().into_owned();
        assert_eq!(with_web_root(&linked, &s(&["serve"])), s(&["serve", "--web-root", &real_web]));
        assert_eq!(with_web_root(&linked, &s(&["serve", "--web-root=/mine"])), s(&["serve", "--web-root=/mine"]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
