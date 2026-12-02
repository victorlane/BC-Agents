//! The gateway speaks the language `bca` chose: settings.json `language`, then the recorded `system-language`,
//! with the app's home deciding when BCA_HOME is unset; nothing set stays Chinese. Data stays as it is.
//! Each run uses its own temporary homes; nothing touches ~/.bca and no service is started.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn temporary(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bca-remote-lang-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the gateway with HOME at `home`, its own state under it, and BCA_HOME set only when given.
fn gateway(home: &Path, bca_home: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bca-remote"));
    command.args(args).env("HOME", home).env("BCA_REMOTE_HOME", home.join("remote")).env_remove("BCA_HOME");
    if let Some(dir) = bca_home {
        command.env("BCA_HOME", dir);
    }
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_and_errors_follow_the_recorded_language() {
    let base = temporary("recorded");
    let app = base.join("app");
    std::fs::create_dir_all(&app).unwrap();

    let help = stdout(&gateway(&base, Some(&app), &["help"]));
    assert!(help.starts_with("BC Agents 远程入口"), "nothing recorded stays Chinese: {help}");

    std::fs::write(app.join("system-language"), "en-US").unwrap();
    let help = stdout(&gateway(&base, Some(&app), &["help"]));
    assert!(help.starts_with("BC Agents remote gateway"), "{help}");
    assert!(help.contains("Control a paired remote Mac"), "the control commands' help too: {help}");
    assert!(!help.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "no Chinese left in the English help: {help}");

    let unknown = gateway(&base, Some(&app), &["bogus"]);
    assert!(!unknown.status.success());
    assert!(stderr(&unknown).contains("Unknown command \"bogus\""), "{}", stderr(&unknown));

    // A control command with no saved Mac, refused before anything is reached.
    let agents = gateway(&base, Some(&app), &["agents"]);
    assert!(stderr(&agents).contains("No remote Mac is saved yet"), "{}", stderr(&agents));

    let relay_help = stdout(&gateway(&base, Some(&app), &["relay", "help"]));
    assert!(relay_help.contains("HTTPS reverse proxy"), "{relay_help}");

    std::fs::write(app.join("system-language"), "zh-Hans-CN").unwrap();
    let agents = gateway(&base, Some(&app), &["agents"]);
    assert!(stderr(&agents).contains("还没有保存远端 Mac"), "{}", stderr(&agents));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_person_s_choice_beats_the_recorded_language() {
    let base = temporary("choice");
    let app = base.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("system-language"), "en-US").unwrap();
    std::fs::write(app.join("settings.json"), r#"{"language":"zh"}"#).unwrap();
    let help = stdout(&gateway(&base, Some(&app), &["help"]));
    assert!(help.starts_with("BC Agents 远程入口"), "{help}");

    std::fs::write(app.join("system-language"), "zh-Hans-CN").unwrap();
    std::fs::write(app.join("settings.json"), r#"{"language":"en"}"#).unwrap();
    let help = stdout(&gateway(&base, Some(&app), &["help"]));
    assert!(help.starts_with("BC Agents remote gateway"), "{help}");
    let _ = std::fs::remove_dir_all(&base);
}

/// As launchd starts it: no BCA_HOME, so the desktop app's home (`$HOME/.bca/app`) decides.
#[test]
fn without_bca_home_the_app_s_home_decides() {
    let base = temporary("unset");
    let app = base.join(".bca/app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("system-language"), "en-US").unwrap();
    let help = stdout(&gateway(&base, None, &["help"]));
    assert!(help.starts_with("BC Agents remote gateway"), "{help}");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn data_stays_the_same_in_english() {
    let base = temporary("data");
    let app = base.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("system-language"), "en-US").unwrap();
    let devices = gateway(&base, Some(&app), &["devices"]);
    assert!(devices.status.success(), "{}", stderr(&devices));
    assert_eq!(stdout(&devices).trim(), r#"{"devices":[],"pending":[]}"#);
    let macs = gateway(&base, Some(&app), &["macs"]);
    assert!(macs.status.success(), "{}", stderr(&macs));
    assert_eq!(stdout(&macs).trim(), "");
    let _ = std::fs::remove_dir_all(&base);
}

/// `link` names the management page of the gateway actually running (here on a free port, not 3842), and points to
/// `bca remote status` when none is. The relay is a closed local port; nothing leaves this machine.
#[test]
fn link_names_the_running_gateway_s_port() {
    let base = temporary("link");
    let app = base.join("app");
    let web = base.join("web");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
    std::fs::write(app.join("system-language"), "en-US").unwrap();
    let key = base.join("relay-token");
    std::fs::write(&key, "k".repeat(40)).unwrap();
    let link = |bca_home: &Path| gateway(&base, Some(bca_home), &["link", "http://127.0.0.1:9", "--key-file", key.to_str().unwrap()]);

    let idle = link(&app);
    assert!(idle.status.success(), "{}", stderr(&idle));
    assert!(stdout(&idle).contains("run bca remote status once the gateway is running"), "{}", stdout(&idle));
    assert!(!stdout(&idle).contains("3842"), "{}", stdout(&idle));

    let mut serve = Command::new(env!("CARGO_BIN_EXE_bca-remote"))
        .args(["serve", "--port", "0", "--web-root", web.to_str().unwrap()])
        .env("HOME", &base).env("BCA_REMOTE_HOME", base.join("remote")).env("BCA_HOME", &app)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().unwrap();
    let service = base.join("remote/service.json");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let port = loop {
        if let Ok(text) = std::fs::read_to_string(&service)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(port) = v["port"].as_u64()
        {
            break port;
        }
        assert!(std::time::Instant::now() < end, "the gateway did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_ne!(port, 3842);
    let english = link(&app);
    let zh = base.join("zh");
    std::fs::create_dir_all(&zh).unwrap();
    let chinese = link(&zh);
    let _ = Command::new("kill").args(["-TERM", &serve.id().to_string()]).status();
    let _ = serve.wait();
    assert!(stdout(&english).contains(&format!("Management page on this Mac: http://127.0.0.1:{port}")), "{}", stdout(&english));
    assert!(stdout(&chinese).contains(&format!("本机管理入口：http://127.0.0.1:{port}")), "{}", stdout(&chinese));
    let _ = std::fs::remove_dir_all(&base);
}
