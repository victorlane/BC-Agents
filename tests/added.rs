#![cfg(unix)] // fake agents are sh scripts
//! `bca added` with an isolated BCA_HOME, PATH and Kimi home. HOME stays the user's own: the report only reads.
use serde_json::{Value, json};
use std::{fs, path::{Path, PathBuf}, process::{Command, Output}};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("bca-added-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn home(&self) -> PathBuf { self.0.join("state") }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_bca")).arg("added").args(args)
            .current_dir(&self.0)
            .env_clear().env("HOME", std::env::var_os("HOME").unwrap_or_default()).env("BCA_HOME", self.home())
            .env("BCA_SOCKET", "bca-app-test").env("PATH", self.0.join("bin"))
            .env("BCA_APP_BCA", self.0.join("bin/desktop bca"))
            .env("SHELL", self.0.join("bin/my-tool")).env("KIMI_CODE_HOME", self.0.join("kimi")).output().unwrap()
    }

    fn report(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn text(&self, args: &[&str]) -> String {
        String::from_utf8(self.run(args).stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

/// A program that leaves a mark beside itself if anything runs it.
fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mark = path.with_file_name("was-executed");
    fs::write(path, format!("#!/bin/sh\n: > '{}'\nexit 1\n", mark.display())).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn reporting_never_initializes_an_unused_home_or_migrates_legacy_settings() {
    let f = Fixture::new("permissions");
    assert_eq!(f.report(&["--json"])["permissions"], "own");
    assert!(!f.home().exists());
    assert!(f.text(&["--help"]).contains("usage: bca added"));
    fs::create_dir(f.home()).unwrap();
    fs::write(f.home().join("settings.json"), "{\"font_size\": 13}").unwrap();
    assert_eq!(f.report(&["--json"])["permissions"], "bypass");
    assert_eq!(fs::read_to_string(f.home().join("settings.json")).unwrap(), "{\"font_size\": 13}");
    assert_eq!(fs::read_dir(f.home()).unwrap().count(), 1);
    fs::write(f.home().join("settings.json"), "{broken").unwrap();
    assert_eq!(f.report(&["--json"])["permissions"], "own");
    assert_eq!(fs::read_to_string(f.home().join("settings.json")).unwrap(), "{broken");
}

#[test]
fn report_describes_real_hooks_and_configured_launches_without_executing_them() {
    let f = Fixture::new("added");
    fs::create_dir_all(f.0.join("bin")).unwrap();
    for prog in ["desktop bca", "codex", "my-tool"] { executable(&f.0.join("bin").join(prog)); }
    fs::create_dir_all(f.home()).unwrap();
    fs::write(f.home().join("settings.json"), r#"{"permissions_ask":true}"#).unwrap();
    fs::write(f.home().join("agents.json"), r#"[{"id":"local","command":"my-tool","args":["two words"]}]"#).unwrap();
    fs::create_dir_all(f.0.join("kimi")).unwrap();
    let kimi = f.0.join("kimi/config.toml");
    fs::write(&kimi, "description = 'text with hook kimi Stop'\n").unwrap();
    let report = f.report(&["--json"]);
    assert_eq!(report["your_files"][0]["hooks"], "absent");
    let launches = report["launches"].as_array().unwrap();
    assert_eq!(launches.iter().find(|c| c["agent"] == "local").unwrap()["command"], "'my-tool' 'two words'");
    assert!(report["context"][0].get("text").is_none());
    let codex = launches.iter().find(|l| l["agent"] == "codex").unwrap()["command"].as_str().unwrap();
    assert!(codex.contains("desktop bca") && !codex.contains("dangerously-bypass"), "{codex}");
    let generated = report["own_files"].as_array().unwrap();
    for suffix in ["stepfun/extension.mjs", "stepfun/catalog.json", "qwen/bca-settings.json"] {
        assert!(generated.iter().any(|f| f["path"].as_str().unwrap().ends_with(suffix)), "{suffix}");
    }
    assert!(!f.text(&[]).contains("Reach the other conversations"));
    assert!(f.text(&["--context"]).contains("Reach the other conversations"));
    fs::write(&kimi, bca::launch::kimi_config("", "/previous app/bca").unwrap().unwrap()).unwrap();
    let report = f.report(&["--json", "--context"]);
    assert_eq!(report["your_files"][0]["hooks"], "present");
    assert_eq!(report["your_files"][0]["backup_present"], false);
    assert!(report["context"][0]["text"].as_str().unwrap().contains("desktop bca"));
    assert!(!f.0.join("bin/was-executed").exists());
    assert!(!f.run(&["--bad"]).status.success());
    fs::write(&kimi, "[broken").unwrap();
    assert_eq!(f.report(&["--json"])["your_files"][0]["hooks"], json!("unknown"));
}

#[test]
fn project_memory_and_checkpoints_are_reported_only_as_they_are() {
    let f = Fixture::new("memory");
    fs::create_dir_all(f.0.join("bin")).unwrap();
    executable(&f.0.join("bin/codex"));
    fs::create_dir_all(f.home()).unwrap();
    fs::write(f.home().join("settings.json"), r#"{"agent_permissions":"own"}"#).unwrap();
    // Off: no memory server in any launch, and no memory note.
    let report = f.report(&["--json", "--context"]);
    assert!(report["memory"].is_null());
    let codex = |r: &Value| r["launches"].as_array().unwrap().iter().find(|l| l["agent"] == "codex").unwrap()["command"].as_str().unwrap().to_string();
    assert!(!codex(&report).contains("mcp_servers"));
    assert!(!report["context"].as_array().unwrap().iter().any(|n| n["when"].as_str().unwrap().contains("memory")));
    assert_eq!(report["checkpoints"]["present"], false);
    assert!(report["checkpoints"]["dir"].as_str().unwrap().ends_with("state/checkpoints"));
    assert!(f.text(&[]).contains("Off: no memory server is added to launches."));
    // On, with the user's own server: the current folder's bank, how each agent gets it, and the note.
    fs::write(f.home().join("settings.json"), r#"{"agent_permissions":"own","memory":{"enabled":true,"server":"http://127.0.0.1:9"}}"#).unwrap();
    fs::create_dir(f.home().join("checkpoints")).unwrap();
    let report = f.report(&["--json", "--context"]);
    let memory = &report["memory"];
    let bank = memory["bank"].as_str().unwrap();
    assert!(bank.starts_with("bca-"), "{bank}");
    assert_eq!(memory["endpoint"], format!("http://127.0.0.1:9/mcp/{bank}/"));
    let servers = memory["servers"].as_array().unwrap();
    assert_eq!(servers.iter().map(|s| s["agent"].as_str().unwrap()).collect::<Vec<_>>(), ["claude", "codex", "opencode"]);
    assert!(servers[0]["added"].as_str().unwrap().starts_with("--mcp-config "));
    assert!(codex(&report).contains("mcp_servers.hindsight.url"), "{}", codex(&report));
    let note = report["context"].as_array().unwrap().iter().find(|n| n["when"].as_str().unwrap().contains("memory")).unwrap();
    assert!(note["text"].as_str().unwrap().contains(bank));
    assert_eq!(report["checkpoints"]["present"], true);
    let text = f.text(&[]);
    assert!(text.contains(&format!("bank {bank}")) && text.contains("When a turn ends"), "{text}");
    assert!(!f.0.join("bin/was-executed").exists());
    // Nothing was started or written for the memory server.
    assert!(!f.home().join("memory").exists());
}
