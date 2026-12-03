//! CLI boundary for BC Agents' computer use: the independent macOS helper, or on Windows the in-process provider
//! (`win`), which answers the same requests in the same JSON.
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Read;

#[cfg(target_os = "macos")]
mod runtime;
#[cfg(windows)]
mod win;
mod guide;
mod observation;
pub(crate) mod foreground;


pub const HELP: &str = "bca computer — operate windows on this computer (macOS or Windows), without Orca

  doctor [--json]               check the helper, its signature and system permissions; opens no permission prompt
  guide [--json]
  install                       install the helper BC Agents ships into ~/Applications (also done on first use)
  capabilities / list-apps / permissions / stop
  list-windows --app <bundle-id|pid:PID|app name>
  get-app-state --app <app> [--window-id ID] [--no-screenshot]
    [--match text] [--role type[,type]] [--within element-index] [--ancestors] [--limit count] [--wait-for element text] [--wait-for-gone element text] [--timeout-ms 5000]
    [--wait-for-enabled element text] [--wait-for-window window title]
    [--screenshot-format png|jpeg] [--screenshot-scale ratio] [--screenshot-max-edge pixels]
    [--foreground-fallback]
  click --app <app> --element-index N
  click --app <app> --x X --y Y
  set-value --app <app> --element-index N --value <text>
  type-text / paste-text --app <app> --text <text>
  press-key / hotkey --app <app> --key <Return|CmdOrCtrl+A>
  scroll --app <app> --element-index N --direction <up|down|left|right>
  drag --app <app> --from-element-index N --to-element-index N

Every action returns JSON; screenshots are saved as local files. Read the window first, then use the element indexes it returns.
--text-stdin / --value-stdin read the text from standard input. --session picks a separate operation context.
--full-tree makes an action return the full element tree; by default it may return the changes since the last full snapshot.
--match / --limit narrow the element output and keep the original indexes. --role keeps one kind of element (e.g. button, or 'text field,link');
--within reads one element and what is under it; --ancestors adds the parents of matched elements. --wait-for waits for element text to appear.
--wait-for-gone waits for element text to disappear; a truncated element tree never counts as gone.
--wait-for-enabled checks the accessibility enabled state of the matched element.
--wait-for-window waits for a matching window when reading; after an action, for a newly opened matching window.
--expect-path / --expect-missing-path check an absolute path; a timeout reports failure and the action is not repeated.
--foreground-fallback reads once briefly in the foreground just before a waiting read times out, then restores the previous app; skipped while the person is using the computer.
--background-only allows only reads and AXSetValue on text fields; refuses foreground restore, clicks, synthetic input and the clipboard.
Actions run in the background by default: no switching apps, no moving the mouse, no clipboard. --restore-window and paste-text take the foreground or the clipboard:
they run only once the person has not touched keyboard or mouse for 10 seconds: by default wait up to 90 seconds (--idle-wait-ms changes it, up to 600000; with only --timeout-ms, that is used), and return user_active if they are still busy; afterwards the previous app, window and mouse position are restored.
A middle step of a multi-step foreground flow may add --keep-foreground to keep the foreground for now (the mouse is still restored).
BCA_COMPUTER_FOREGROUND=never or \"computer_foreground\": \"never\" in settings.json forbids the foreground entirely;
BCA_COMPUTER_IDLE_SECONDS / \"computer_idle_seconds\" sets the idle seconds.
On first use run permissions, and the person grants BC Agents Computer Use access in System Settings.
On Windows nothing is installed or granted; apps are named by their program (notepad, pid:1234). Background clicks and
keys are posted to the window; key combinations and drags need --restore-window there.";

pub fn run(args: &[String]) -> Result<(), String> {
    if args.is_empty() || matches!(args[0].as_str(), "help" | "--help" | "-h") {
        println!("{}", HELP);
        return Ok(());
    }
    if args[0] == "guide" { return guide::run(&args[1..]); }
    #[cfg(target_os = "macos")]
    {
        if args[0] == "doctor" {
            if !args[1..].iter().all(|arg| arg == "--json") { return Err("computer doctor only takes --json".into()); }
            let response = runtime::doctor()?;
            println!("{}", serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?);
            if response["ok"] != true { return Err("Computer Use is not ready yet; see the next step in the JSON above".into()); }
            return Ok(());
        }
        if args[0] == "_serve" { return runtime::serve(); }
        if args[0] == "install" {
            let response = runtime::install()?;
            println!("{}", serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?);
            return Ok(());
        }
        if args[0] == "permissions" {
            if args.iter().any(|arg| arg == "--background-only") {
                return Err("--background-only does not open the permissions window; the person should handle permissions separately".into());
            }
            return runtime::permissions();
        }
        let namespace = std::env::var("BCA_ID").unwrap_or_else(|_| "default".into());
        let r = request(args, &namespace)?;
        let gate = foreground::Gate::from_environment(runtime::home()?)?;
        let mut response = observation::execute_gated(r, &gate, runtime::call)?;
        runtime::persist_screenshot(&mut response);
        println!("{}", serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?);
        if response["ok"] == false { return Err("The action did not complete; see error above".into()); }
        Ok(())
    }
    #[cfg(windows)]
    {
        match args[0].as_str() {
            "doctor" => {
                if !args[1..].iter().all(|arg| arg == "--json") { return Err("computer doctor only takes --json".into()); }
                println!("{}", serde_json::to_string_pretty(&win::doctor()).map_err(|e| e.to_string())?);
                return Ok(());
            }
            "install" => {
                println!("{}", serde_json::to_string_pretty(&json!({"ok":true,"result":{"installed":"built_in",
                    "nextStep":"Nothing to install on Windows; bca computer doctor"}})).map_err(|e| e.to_string())?);
                return Ok(());
            }
            "permissions" => {
                println!("Windows needs no permission for computer use; bca computer doctor reports ready.");
                return Ok(());
            }
            _ => {}
        }
        let namespace = std::env::var("BCA_ID").unwrap_or_else(|_| "default".into());
        let r = request(args, &namespace)?;
        let gate = foreground::Gate::from_environment(win::home()?)?;
        let response = observation::execute_gated(r, &gate, win::call)?;
        println!("{}", serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?);
        if response["ok"] == false { return Err("The action did not complete; see error above".into()); }
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    Err("computer use supports macOS and Windows".into())
}

pub fn request(args: &[String], namespace: &str) -> Result<Value, String> {
    let command = args.first().ok_or("Missing computer subcommand")?.as_str();
    let method = match command {
        "capabilities" => "handshake", "list-apps" => "listApps", "list-windows" => "listWindows",
        "get-app-state" => "getAppState", "click" => "click", "set-value" => "setValue",
        "type-text" => "typeText", "paste-text" => "pasteText", "press-key" => "pressKey",
        "hotkey" => "hotkey", "scroll" => "scroll", "drag" => "drag",
        "perform-secondary-action" => "performSecondaryAction", "stop" => "stop",
        _ => return Err(format!("Unknown computer subcommand {command}")),
    };
    let mut params = json!({"session": namespace});
    let mut seen = HashSet::new();
    let mut words = args[1..].iter();
    while let Some(flag) = words.next() {
        let (key, kind) = match flag.as_str() {
            "--json" => continue,
            "--app" => ("app", "text"), "--session" => ("session", "text"),
            "--window-id" => ("windowId", "integer"), "--window-index" => ("windowIndex", "integer"),
            "--element-index" => ("elementIndex", "integer"),
            "--from-element-index" => ("fromElementIndex", "integer"), "--to-element-index" => ("toElementIndex", "integer"),
            "--x" => ("x", "number"), "--y" => ("y", "number"),
            "--from-x" => ("fromX", "number"), "--from-y" => ("fromY", "number"),
            "--to-x" => ("toX", "number"), "--to-y" => ("toY", "number"),
            "--direction" => ("direction", "text"), "--pages" => ("pages", "number"),
            "--text" => ("text", "text"), "--value" => ("value", "text"), "--key" => ("key", "text"),
            "--action" => ("action", "text"), "--mouse-button" => ("mouseButton", "text"),
            "--modifiers" => ("modifiers", "text"), "--click-count" => ("clickCount", "integer"),
            "--no-screenshot" => ("noScreenshot", "bool"), "--restore-window" => ("restoreWindow", "bool"),
            "--keep-foreground" => ("keepForeground", "bool"),
            "--screenshot-format" => ("screenshotFormat", "text"),
            "--screenshot-scale" => ("screenshotScale", "number"),
            "--screenshot-max-edge" => ("screenshotMaxEdge", "integer"),
            "--full-tree" => ("fullTree", "bool"),
            "--background-only" => ("backgroundOnly", "bool"),
            "--match" => ("match", "text"), "--limit" => ("limit", "integer"),
            "--role" => ("role", "text"), "--within" => ("within", "integer"), "--ancestors" => ("ancestors", "bool"),
            "--wait-for" => ("waitFor", "text"), "--timeout-ms" => ("timeoutMs", "integer"),
            "--idle-wait-ms" => ("idleWaitMs", "integer"),
            "--wait-for-gone" => ("waitForGone", "text"),
            "--wait-for-enabled" => ("waitForEnabled", "text"),
            "--wait-for-window" => ("waitForWindow", "text"),
            "--expect-path" => ("expectPath", "text"), "--expect-missing-path" => ("expectMissingPath", "text"),
            "--foreground-fallback" => ("foregroundFallback", "bool"),
            "--text-stdin" => ("text", "stdin"), "--value-stdin" => ("value", "stdin"),
            _ => return Err(format!("Unknown option {flag}")),
        };
        if !seen.insert(key) { return Err(format!("Repeated option: {flag}")); }
        let value = match kind {
            "bool" => json!(true),
            "stdin" => {
                let mut text = String::new();
                std::io::stdin().take(1024 * 1024 + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
                if text.len() > 1024 * 1024 { return Err("Input text is over 1 MB".into()); }
                json!(text)
            }
            _ => {
                let text = words.next().ok_or_else(|| format!("{flag} needs a value"))?;
                match kind {
                    "integer" => json!(text.parse::<u32>().map_err(|_| format!("{flag} needs a non-negative integer"))?),
                    "number" => {
                        let n = text.parse::<f64>().map_err(|_| format!("{flag} needs a number"))?;
                        if !n.is_finite() || n < 0.0 { return Err(format!("{flag} needs a non-negative finite number")); }
                        json!(n)
                    }
                    _ => json!(text),
                }
            }
        };
        params[key] = value;
    }
    if !matches!(command, "capabilities" | "list-apps" | "stop") && params["app"].as_str().is_none_or(|s| s.trim().is_empty()) {
        return Err("Name the app to operate with --app".into());
    }
    if seen.contains("windowId") && seen.contains("windowIndex") {
        return Err("Use either --window-id or --window-index, not both".into());
    }
    observation::validate(method, &params)?;
    Ok(json!({"id": 1, "method": method, "params": params}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(words: &[&str]) -> Vec<String> { words.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn window_observation_preserves_target_and_agent_namespace() {
        let r = request(&args(&["get-app-state", "--app", "pid:123", "--window-id", "42", "--no-screenshot"]), "agent-a").unwrap();
        assert_eq!(r["method"], "getAppState");
        assert_eq!(r["params"], json!({"app":"pid:123", "windowId":42, "noScreenshot":true, "session":"agent-a"}));
    }

    #[test]
    fn semantic_action_preserves_literal_text() {
        let r = request(&args(&["set-value", "--app", "TextEdit", "--element-index", "7", "--value", "中文\n$(not-a-shell)" ]), "a").unwrap();
        assert_eq!(r["params"]["value"], "中文\n$(not-a-shell)");
        assert_eq!(r["params"]["elementIndex"], 7);
        assert_eq!(r["method"], "setValue");
    }

    #[test]
    fn rejects_ambiguous_or_invalid_targets_before_starting_helper() {
        for words in [
            vec!["click", "--element-index", "3"],
            vec!["click", "--app", "x", "--element-index", "-1"],
            vec!["click", "--app", "x", "--window-id", "3", "--window-index", "0"],
            vec!["click", "--app", "x", "--x", "nan", "--y", "2"],
            vec!["click", "--app", "x", "--typo"],
            vec!["click", "--app", "x", "--app", "y"],
        ] { assert!(request(&args(&words), "a").is_err(), "{words:?}"); }
    }

    #[test]
    fn global_reads_do_not_need_a_target() {
        assert_eq!(request(&args(&["capabilities", "--json"]), "a").unwrap()["method"], "handshake");
        assert_eq!(request(&args(&["list-apps"]), "a").unwrap()["method"], "listApps");
    }

    #[test]
    fn disappearance_wait_is_passed_to_observation() {
        let r = request(&args(&["get-app-state", "--app", "test", "--wait-for-gone", "Saving", "--timeout-ms", "2500"]), "a").unwrap();
        assert_eq!(r["params"]["waitForGone"], "Saving");
        assert_eq!(r["params"]["timeoutMs"], 2500);
        assert!(request(&args(&["list-apps", "--wait-for-gone", "x"]), "a").is_err());
    }

    #[test]
    fn screenshot_options_use_positive_caps_and_cannot_be_silently_ignored() {
        let request_args = args(&["get-app-state", "--app", "test", "--screenshot-format", "jpeg",
            "--screenshot-scale", "0.5", "--screenshot-max-edge", "800"]);
        let r = request(&request_args, "a").unwrap();
        assert_eq!(r["params"]["screenshotFormat"], "jpeg");
        assert_eq!(r["params"]["screenshotScale"], 0.5);
        assert_eq!(r["params"]["screenshotMaxEdge"], 800);
        for options in [
            vec!["--screenshot-format", "webp"],
            vec!["--screenshot-max-edge", "0"],
            vec!["--screenshot-scale", "0"],
            vec!["--no-screenshot", "--screenshot-format", "jpeg"],
        ] {
            let all = [&["get-app-state", "--app", "test"][..], &options].concat();
            assert!(request(&args(&all), "a").is_err(), "{all:?}");
        }
    }

    #[test]
    fn full_tree_can_be_requested_for_window_actions() {
        let r = request(&args(&["click", "--app", "test", "--element-index", "7", "--full-tree"]), "a").unwrap();
        assert_eq!(r["params"]["fullTree"], true);
        assert!(request(&args(&["list-apps", "--full-tree"]), "a").is_err());
    }

    #[test]
    fn background_only_rejects_intrusive_requests_before_starting_helper() {
        for command in ["click", "type-text", "paste-text", "press-key", "hotkey", "scroll", "drag", "perform-secondary-action", "stop"] {
            assert!(request(&args(&[command, "--app", "test", "--background-only"]), "a").is_err(), "{command}");
        }
        for option in ["--restore-window", "--foreground-fallback"] {
            assert!(request(&args(&["get-app-state", "--app", "test", "--background-only", option]), "a").is_err());
        }
        let r = request(&args(&["set-value", "--app", "test", "--element-index", "7", "--value", "hello", "--background-only"]), "a").unwrap();
        assert_eq!(r["params"]["backgroundOnly"], true);
    }
}
