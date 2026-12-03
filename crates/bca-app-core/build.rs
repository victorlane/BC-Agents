//! What the updater compares (`update::BUILD`, `update::CHANNEL`).
//!
//! `BCA_BUILD`: the commit time (Unix seconds) of the source this was built from, so two builds of one version can
//! be told apart; `BCA_BUILD` in the environment wins, and outside Git it is 0. `BCA_CHANNEL`: `stable` for the
//! tagged releases (release-native.yml sets it), `dev` (the default) for everything else, which follows `main`.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=BCA_BUILD");
    println!("cargo:rerun-if-env-changed=BCA_CHANNEL");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // A new commit moves HEAD or the branch it points at.
    if let Ok(dir) = Command::new("git").args(["rev-parse", "--absolute-git-dir"]).current_dir(&root).output() {
        let dir = String::from_utf8_lossy(&dir.stdout).trim().to_string();
        if !dir.is_empty() {
            println!("cargo:rerun-if-changed={dir}/HEAD");
            println!("cargo:rerun-if-changed={dir}/refs/heads");
            println!("cargo:rerun-if-changed={dir}/packed-refs");
        }
    }
    let build = std::env::var("BCA_BUILD").ok().filter(|b| b.parse::<u64>().is_ok()).unwrap_or_else(|| {
        Command::new("git")
            .args(["log", "-1", "--format=%ct"])
            .current_dir(&root)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|b| b.parse::<u64>().is_ok())
            .unwrap_or_else(|| "0".into())
    });
    let channel = match std::env::var("BCA_CHANNEL").as_deref() {
        Ok("stable") => "stable",
        _ => "dev",
    };
    println!("cargo:rustc-env=BCA_BUILD={build}");
    println!("cargo:rustc-env=BCA_CHANNEL={channel}");
}
