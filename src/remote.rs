//! The remote gateway is a separate program, so the desktop and hooks do not load a web server. The release app
//! carries it (`Shifu.app/Contents/Resources/remote/shifu-remote`); a source install puts it in
//! `~/.shifu/remote/bin` (scripts/install-remote.sh).

use crate::platform::Canonical;
use crate::agent::Res;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where to look for the gateway, in order: `SHIFU_REMOTE_BIN`; a source install in `~/.shifu/remote/bin`; the copy
/// in the app this CLI belongs to (`Resources/bin/shifu` next to `Resources/remote/shifu-remote`); the app in
/// `~/Applications`.
fn candidates(env: Option<PathBuf>, home: &Path, exe: Option<&Path>) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = env.into_iter().collect();
    found.push(home.join(".shifu/remote/bin/shifu-remote"));
    if let Some(resources) = exe.and_then(Path::parent).and_then(Path::parent) {
        found.push(resources.join("remote/shifu-remote"));
    }
    found.push(home.join("Applications/Shifu.app/Contents/Resources/remote/shifu-remote"));
    found
}

pub fn run(args: &[String]) -> Res<()> {
    crate::bridge::default_to_app();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    // The real path: a `shifu` on PATH is often a symlink to the one inside the app.
    let exe = crate::commands::shifu_exe().ok();
    let binary = match std::env::var_os("SHIFU_REMOTE_BIN").map(PathBuf::from) {
        // A path set on purpose is used, or reported; never skipped for another.
        Some(set) if set.is_file() => set,
        Some(set) => {
            return Err(crate::trf!(
                "SHIFU_REMOTE_BIN 指向的远程入口不存在：{}。改成正确的路径，或去掉这个变量。",
                "SHIFU_REMOTE_BIN points at no remote gateway: {}. Correct the path, or unset it.",
                set.display()
            ));
        }
        None => match candidates(None, &home, exe.as_deref()).into_iter().find(|p| p.is_file()) {
            Some(found) => found,
            None => {
                return Err(crate::lang::tr(
                    "找不到远程入口。用发布版 Shifu.app（自带远程入口），或在 Shifu 源码里运行 bash scripts/install-remote.sh。",
                    "The remote gateway was not found. Use the release Shifu.app (it carries one), or run bash scripts/install-remote.sh in the Shifu source.",
                )
                .into());
            }
        },
    };
    let args = with_web_root(&binary, args);
    Err(crate::trf!("启动远程入口失败: {}", "Starting the remote gateway failed: {}", crate::platform::exec(Command::new(&binary).args(&args))))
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
        let exe = Path::new("/Users/me/Applications/Shifu.app/Contents/Resources/bin/shifu");
        let list = candidates(None, home, Some(exe));
        assert_eq!(list[0], home.join(".shifu/remote/bin/shifu-remote"));
        assert_eq!(list[1], PathBuf::from("/Users/me/Applications/Shifu.app/Contents/Resources/remote/shifu-remote"));
        let set = candidates(Some(PathBuf::from("/opt/gw")), home, Some(exe));
        assert_eq!(set[0], PathBuf::from("/opt/gw"));
    }

    #[test]
    fn the_gateway_s_own_web_pages_are_used_unless_given() {
        let dir = std::env::temp_dir().join(format!("shifu-remote-web-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(dir.join("web/index.html"), "").unwrap();
        let gateway = dir.join("shifu-remote");
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let web = dir.join("web").to_string_lossy().into_owned();
        assert_eq!(with_web_root(&gateway, &s(&["start"])), s(&["start", "--web-root", &web]));
        assert_eq!(with_web_root(&gateway, &s(&["serve", "--port", "1"])), s(&["serve", "--port", "1", "--web-root", &web]));
        assert_eq!(with_web_root(&gateway, &s(&["start", "--web-root", "/mine"])), s(&["start", "--web-root", "/mine"]));
        assert_eq!(with_web_root(&gateway, &s(&["agents"])), s(&["agents"]));
        assert_eq!(with_web_root(Path::new("/nowhere/shifu-remote"), &s(&["start"])), s(&["start"]));
        // A linked gateway (~/.shifu/remote/bin/shifu-remote -> the app's) uses the web pages beside its target.
        let linked = dir.join("bin/shifu-remote");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(&gateway, "").unwrap();
        std::os::unix::fs::symlink(&gateway, &linked).unwrap();
        let real_web = dir.canonical().unwrap().join("web").to_string_lossy().into_owned();
        assert_eq!(with_web_root(&linked, &s(&["serve"])), s(&["serve", "--web-root", &real_web]));
        assert_eq!(with_web_root(&linked, &s(&["serve", "--web-root=/mine"])), s(&["serve", "--web-root=/mine"]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
