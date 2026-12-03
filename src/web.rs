//! Optional Node/Playwright runtime; the ordinary CLI has no browser dependency.
use crate::agent::Res;
use std::path::PathBuf;

fn runtime() -> Res<PathBuf> {
    if let Some(path) = std::env::var_os("BCA_WEB_RUNTIME") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path).ok_or_else(|| "BCA_WEB_RUNTIME does not point to the web task pool entry.".into());
    }
    if let Ok(executable) = std::env::current_exe() {
        let bundled = executable.parent().unwrap_or(&executable).join("web/cli.mjs");
        if bundled.is_file() { return Ok(bundled); }
    }
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("web/cli.mjs");
    source.is_file().then_some(source).ok_or_else(|| "Cannot find the web runtime entry; use an install package that includes the web folder.".into())
}

pub fn run(args: &[String]) -> Res<()> {
    let path = runtime().map_err(|error| unavailable(args, error))?;
    // The Node runtime speaks English (web/lang.mjs).
    let status = crate::platform::command("node").arg(path).args(args).env("BCA_UI_LANG", "en").status()
        .map_err(|error| unavailable(args, format!("Cannot start the web entry; check that Node.js is installed: {error}")))?;
    if status.success() { Ok(()) } else { Err("The web request did not succeed; the JSON above says whether it ran. Do not resend changing actions automatically.".into()) }
}

fn unavailable(args: &[String], message: String) -> String {
    if args.first().is_some_and(|command| command == "request") {
        println!("{}", serde_json::json!({"ok": false, "error": {"code": "RUNTIME_UNAVAILABLE", "message": message, "phase": "not_dispatched"}}));
    }
    message
}
