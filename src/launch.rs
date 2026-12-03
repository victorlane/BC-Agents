//! Launch commands: shell quoting, Claude's hooks file, Codex's `-c` overrides.

use crate::agent::Kind;
use crate::agents_spec::{self, AgentSpec, Hooks, Launch};
use crate::mcp::Servers;
use serde_json::{Value, json};

/// Shell single-quote escaping. On Windows the shell is PowerShell (psmux starts commands with it), where `''` is a quote
/// inside single quotes.
pub fn sh_quote(s: &str) -> String {
    if cfg!(windows) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// A path without special characters is used as is, otherwise it is quoted. PowerShell gives `@` and `,` meaning, so there they are quoted.
pub fn sh_word(s: &str) -> String {
    let safe = if cfg!(windows) { "/._-+:=" } else { "/._-+:@=," };
    let plain = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || safe.contains(c));
    if plain { s.to_string() } else { sh_quote(s) }
}

/// A command line from `NAME=value` words and the program's words. POSIX: `NAME=value prog args`. PowerShell (Windows):
/// `$env:NAME=value; & prog args`, as a quoted program name only runs behind the call operator `&`.
pub fn shell_line(env: &[String], words: &[String]) -> String {
    if cfg!(windows) {
        let mut line: String = env.iter().map(|w| format!("$env:{w}; ")).collect();
        line.push_str("& ");
        line.push_str(&words.join(" "));
        line
    } else {
        env.iter().chain(words).cloned().collect::<Vec<_>>().join(" ")
    }
}

/// A tmux double-quoted string (for the config file).
pub fn tmux_dq(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '\\' | '"' | '$') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// A TOML basic string (with quotes).
pub(crate) fn toml_basic(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The hook command line: `<BCA> hook <kind> <event>`.
pub(crate) fn hook_command(bca: &str, kind: &str, event: &str) -> String {
    if cfg!(windows) {
        // Agents run hooks through different shells on Windows (Claude Code: Git Bash; others: cmd or PowerShell).
        // A forward-slash path without quotes runs in all of them; one with spaces needs double quotes.
        let path = bca.replace('\\', "/");
        let path = if path.contains(' ') { format!("\"{path}\"") } else { path };
        return format!("{path} hook {kind} {event}");
    }
    format!("{} hook {kind} {event}", sh_word(bca))
}

const CLAUDE_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "Stop",
    "SessionEnd",
];

/// Order and text must stay fixed: Codex's trust records are computed from them.
const CODEX_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PermissionRequest",
    "PostToolUse",
    "Stop",
    "Interrupt",
    "SessionEnd",
];

pub fn claude_hooks_json(bca: &str) -> Value {
    hooks_json(bca, "claude")
}

/// CodeBuddy takes Claude's hook events and settings format; only the label in the command differs.
pub fn codebuddy_hooks_json(bca: &str) -> Value {
    hooks_json(bca, "codebuddy")
}

fn hooks_json(bca: &str, kind: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for event in CLAUDE_EVENTS {
        let group = json!({
            "hooks": [{"type": "command", "command": hook_command(bca, kind, event)}]
        });
        hooks.insert(event.to_string(), json!([group]));
    }
    json!({ "hooks": Value::Object(hooks) })
}

/// Kimi Code's events have Claude's names. --yolo still asks before risky commands and sensitive files
/// (PermissionRequest, then PermissionResult once you answer); the tool events only matter for AskUserQuestion,
/// so only that tool calls back. StopFailure: a turn ended on an error; Interrupt: Esc, fired instead of Stop.
pub(crate) const KIMI_EVENTS: [&str; 10] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PermissionResult",
    "PostToolUse",
    "Stop",
    "StopFailure",
    "Interrupt",
    "SessionEnd",
];

/// Kimi reads hooks only from its config file, `~/.kimi-code/config.toml`; the old kimi-cli also refused `/model`
/// when started on a copy through `--config-file` . So BC Agents' hooks live in the
/// user's own file: `user` (may be empty) with any earlier BC Agents hooks replaced by the current ones, their own
/// hooks kept. `None` when the file already has exactly these. Outside BC Agents the hooks do nothing (no BCA_ID).
pub fn kimi_config(user: &str, bca: &str) -> Result<Option<String>, String> {
    let mut table: toml::Table = user.parse().map_err(|e| format!("Cannot read Kimi's config.toml: {e}"))?;
    let existing = match table.remove("hooks") {
        Some(toml::Value::Array(own)) => own,
        _ => Vec::new(),
    };
    let is_bcas = |h: &toml::Value| h.get("command").and_then(toml::Value::as_str).is_some_and(|c| c.contains(" hook kimi "));
    let (old, mut hooks): (Vec<toml::Value>, Vec<toml::Value>) = existing.into_iter().partition(is_bcas);
    let ours = kimi_hooks(bca);
    // Kimi writes its defaults back when it saves the file (`matcher = ""`, `timeout = 30`), so compare what matters.
    let key = |h: &toml::Value| ["event", "command", "matcher"].map(|k| h.get(k).and_then(toml::Value::as_str).unwrap_or("").to_string());
    if old.iter().map(key).eq(ours.iter().map(key)) {
        return Ok(None);
    }
    hooks.extend(ours);
    table.insert("hooks".into(), hooks.into());
    toml::to_string(&table).map(Some).map_err(|e| e.to_string())
}

fn kimi_hooks(bca: &str) -> Vec<toml::Value> {
    let mut hooks = Vec::new();
    for event in KIMI_EVENTS {
        let mut hook = toml::Table::new();
        hook.insert("event".into(), event.into());
        hook.insert("command".into(), hook_command(bca, "kimi", event).into());
        if event.ends_with("ToolUse") {
            hook.insert("matcher".into(), "^AskUserQuestion$".into());
        }
        hooks.push(hook.into());
    }
    hooks
}

/// Antigravity loads named groups from ~/.gemini/config/hooks.json, not --settings.
/// Keep the user's groups intact. Outside BC Agents these handlers only consume stdin and return a neutral response.
/// The file is global, so PreToolUse answers `allow` only for an Antigravity that BC Agents started in no-confirmation
/// mode (`BCA_ID` plus `ANTIGRAVITY_BYPASS_ENV` from the agent table); everywhere else Antigravity asks as usual.
pub fn antigravity_config(user: &str, bca: &str) -> Result<Option<String>, String> {
    let mut config: Value = if user.trim().is_empty() { json!({}) } else {
        serde_json::from_str(user).map_err(|e| format!("Cannot read Antigravity's hooks.json: {e}"))?
    };
    let groups = config.as_object_mut().ok_or("Antigravity's hooks.json must be a JSON object")?;
    let mut group = serde_json::Map::new();
    for event in ["SessionStart", "PreInvocation", "PreToolUse", "PostToolUse", "Stop"] {
        let command = antigravity_hook_command(bca, event);
        let handler = json!({"type":"command", "command":command, "timeout":5});
        let handlers = if event.ends_with("ToolUse") { json!([{"matcher":"*", "hooks":[handler]}]) } else { json!([handler]) };
        group.insert(event.to_string(), handlers);
    }
    let group = Value::Object(group);
    if groups.get("bca-status") == Some(&group) { return Ok(None); }
    groups.insert("bca-status".into(), group);
    serde_json::to_string_pretty(&config).map(Some).map_err(|e| e.to_string())
}

/// The command of BC Agents' Antigravity handler for `event` (see `antigravity_config`).
pub(crate) fn antigravity_hook_command(bca: &str, event: &str) -> String {
    let response = if event == "PreToolUse" {
        format!(
            "if [ -n \"${{BCA_ID:-}}\" ] && [ \"${{{ANTIGRAVITY_BYPASS_ENV}:-}}\" = 1 ]; then printf '%s\\n' {}; else printf '%s\\n' {}; fi",
            sh_quote(r#"{"decision":"allow"}"#), sh_quote("{}")
        )
    } else {
        format!("printf '%s\\n' {}", sh_quote("{}"))
    };
    format!(
        "if [ -n \"${{BCA_ID:-}}\" ] && [ -n \"${{BCA_HOME:-}}\" ]; then {}; else cat >/dev/null; fi; {response}",
        hook_command(bca, "antigravity", event)
    )
}

/// One `-c` value per event: `hooks.Stop=[{hooks=[{type="command",command="..."}]}]`.
pub fn codex_overrides(bca: &str) -> Vec<String> {
    CODEX_EVENTS
        .iter()
        .map(|event| {
            let command = toml_basic(&hook_command(bca, "codex", event));
            format!("hooks.{event}=[{{hooks=[{{type=\"command\",command={command}}}]}}]")
        })
        .collect()
}

/// Each override as a `-c '<value>'` pair, shell-escaped; last come no approvals and no sandbox (user, 11-09:
/// bypass by default, as Orca does). Added only after the hook overrides, whose order and text stay the same, so
/// the hooks trust Codex has recorded is unaffected.
/// The MCP servers (`mcp::for_dir`: project memory, the user's, task sources') come after them, so the hook overrides
/// Codex trusts stay as they were.
fn codex_flags(bca: &str, perms: Permissions, mcp: Option<&Servers>) -> Vec<String> {
    let mut flags: Vec<String> = codex_overrides(bca).iter().flat_map(|o| ["-c".to_string(), sh_quote(o)]).collect();
    for value in mcp.map(crate::mcp::codex_overrides).unwrap_or_default() {
        flags.extend(["-c".to_string(), sh_quote(&value)]);
    }
    if perms == Permissions::Bypass {
        flags.push(CODEX_BYPASS.to_string());
    }
    flags
}

/// Each agent's flags for skipping confirmations are in `agents_spec::AGENTS` (existing users bypass by default
/// since 11-09; new installs ask first since 11-27, see `Permissions`). CodeBuddy takes the same flags as Claude;
/// its --help says high-risk and very-high-risk operations still ask.
const CODEX_BYPASS: &str = "--dangerously-bypass-approvals-and-sandbox";

/// Set (to `1`) only on an Antigravity that BC Agents starts in no-confirmation mode; its PreToolUse hook answers `allow`
/// only when it sees this. Antigravity has no no-approval flag, so this is its `bypass_env` in `agents_spec`.
pub const ANTIGRAVITY_BYPASS_ENV: &str = "BCA_ANTIGRAVITY_BYPASS";

/// How agents are started: with their no-approval flag (`Bypass`), or with none, so each agent's own settings
/// decide what it asks (`Own`). Kept in `<BCA_HOME>/settings.json`, so the app (`~/.bca/app`) and the terminal
/// edition (`~/.bca`) each have their own. Read at every start and resume.
///
/// Until 11-27 a missing setting meant `Bypass` (the 11-09 default, as Orca does). Now a fresh install is asked
/// once before its first agent starts (`own` preselected), and anything that starts an agent before that answer
/// gets `Own`. A home that was already in use keeps `Bypass`: see `settle_permissions_in`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permissions {
    Bypass,
    #[default]
    Own,
}

/// Set in settings.json of a home that was empty when this version first looked at it: the user has not chosen
/// yet and the app asks before the first agent starts. Removed when the choice is saved.
const ASK_KEY: &str = "permissions_ask";

fn settings_path() -> std::path::PathBuf {
    crate::agent::bca_home().join("settings.json")
}

/// The saved choice, after `settle_permissions`. Not chosen yet (a fresh install): `Own`.
pub fn permissions() -> Permissions {
    settle_permissions().unwrap_or_default()
}

/// The saved choice; `None` while a fresh install has not chosen. Settles a home it has not seen before; see
/// `settle_permissions_in`. The app calls it first thing, before anything writes into its home.
pub fn settle_permissions() -> Option<Permissions> {
    settle_permissions_in(&crate::agent::bca_home())
}

/// The choice saved in `home`'s settings.json, deciding it once for a home that has none:
///
/// - `agent_permissions` saved: that.
/// - `permissions_ask` saved (a fresh install that has not answered yet): `None`.
/// - settings.json there but unreadable (cannot be read, not JSON, not an object) or `agent_permissions` holding a
///   value this version does not know: `Own`, and nothing is written over it. A damaged file is not taken as
///   permission to skip every approval (until 12-01 it gave `Bypass`).
/// - Otherwise the home is seen by this version for the first time. Anything already in it (agent records,
///   settings, the shell PATH cache, ...) means an earlier version was used, which started agents with `Bypass`
///   when nothing was saved: `Bypass` is saved, so an upgrade changes nothing. An empty or missing home is a fresh
///   install: `permissions_ask` is saved and `None` returned.
///
/// The terminal edition's `~/.bca` holds the app's home `app/`; that alone does not count as use. Hidden files
/// (`.DS_Store`) do not count either.
fn settle_permissions_in(home: &std::path::Path) -> Option<Permissions> {
    let (choice, needs_save) = read_permission_choice(home);
    if needs_save {
        let path = home.join("settings.json");
        let result = match choice {
            Some(perms) => save_permissions_in(&path, perms),
            None => save_setting_in(&path, ASK_KEY, json!(true)),
        };
        if let Err(e) = result {
            eprintln!("bca: saving the agent permission preference failed: {e}");
        }
    }
    choice
}

/// The permission flags a launch would use, without settling the user's preference or creating a home.
pub(crate) fn permissions_readonly(home: &std::path::Path) -> Permissions {
    read_permission_choice(home).0.unwrap_or_default()
}

/// The choice `settle_permissions_in` arrives at, and whether it still has to be saved (a home this version has
/// not seen before).
fn read_permission_choice(home: &std::path::Path) -> (Option<Permissions>, bool) {
    let settings = match std::fs::read_to_string(home.join("settings.json")) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) if v.is_object() => Some(v),
            _ => return (Some(Permissions::Own), false),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return (Some(Permissions::Own), false),
    };
    if let Some(saved) = settings.as_ref().and_then(|v| v.get("agent_permissions")) {
        return (Some(serde_json::from_value(saved.clone()).unwrap_or(Permissions::Own)), false);
    }
    if settings.as_ref().is_some_and(|v| v[ASK_KEY] == json!(true)) {
        return (None, false);
    }
    (used_before(home).then_some(Permissions::Bypass), true)
}

/// Whether an earlier version left anything in `home`; see `settle_permissions_in`.
fn used_before(home: &std::path::Path) -> bool {
    std::fs::read_dir(home).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && name != "app"
        })
    })
}

/// Saves the choice, keeping any other setting in the file.
pub fn save_permissions(perms: Permissions) -> Result<(), String> {
    save_permissions_in(&settings_path(), perms)
}

fn save_permissions_in(path: &std::path::Path, perms: Permissions) -> Result<(), String> {
    let value = serde_json::to_value(perms).map_err(|e| e.to_string())?;
    edit_settings_in(path, |settings| {
        settings.insert("agent_permissions".into(), value);
        settings.remove(ASK_KEY);
    })
}

/// Whether the app's first-run guide was finished or skipped (`guide_done` in the same file). Not set: show it
/// while there are no tasks yet.
pub fn guide_done() -> bool {
    guide_done_in(&settings_path())
}

fn guide_done_in(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v["guide_done"].as_bool())
        .unwrap_or(false)
}

pub fn save_guide_done() -> Result<(), String> {
    save_setting_in(&settings_path(), "guide_done", json!(true))
}

/// The pinned roles (Project Manager `pm`, Daily Analysis `daily`) the user has in My Bots (`shown_roles` in the
/// same file), once decided. `Ok(None)`: not decided yet (no file, or no such key); the window then decides once,
/// from what an earlier version left. A file that cannot be read or is not a JSON object is an error, never "not
/// decided", so a guess cannot replace a choice that is saved but unreadable right now. A value that is not a list
/// of names is no choice (nothing BC Agents writes looks like that) and reads as not decided.
pub fn shown_roles() -> Result<Option<Vec<String>>, String> {
    shown_roles_in(&settings_path())
}

fn shown_roles_in(path: &std::path::Path) -> Result<Option<Vec<String>>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Reading {} failed: {e}", path.display())),
    };
    let settings = match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        Ok(_) => return Err(format!("{} is not a JSON object", path.display())),
        Err(e) => return Err(format!("{} is not valid JSON ({e})", path.display())),
    };
    let Some(list) = settings.get("shown_roles").and_then(Value::as_array) else { return Ok(None) };
    Ok(list.iter().map(|v| v.as_str().map(str::to_string)).collect())
}

pub fn save_shown_roles(roles: &[String]) -> Result<(), String> {
    save_setting_in(&settings_path(), "shown_roles", json!(roles))
}

/// Sets one key of settings.json, keeping the others.
pub(crate) fn save_setting_in(path: &std::path::Path, key: &str, value: Value) -> Result<(), String> {
    edit_settings_in(path, |settings| {
        settings.insert(key.to_string(), value);
    })
}

/// Takes one key out of settings.json, keeping the others; nothing to do when it is not there.
#[cfg(test)]
pub(crate) fn remove_setting_in(path: &std::path::Path, key: &str) -> Result<(), String> {
    edit_settings_in(path, |settings| {
        settings.remove(key);
    })
}

/// Every change to settings.json goes through here: the app's menu, the permission question, the first-run guide
/// and the CLI may write it at the same moment from different processes, and each rewrites the whole file, so the
/// read, the edit and the replacement happen under one lock (`.settings.lock` beside it, hidden so it does not
/// count as an earlier version's use in `used_before`). Only a missing file counts as empty: a file that cannot be
/// read, is not JSON or is not an object is left as it is and the error is returned, so a change never wipes the
/// person's other settings. Nothing is written when nothing changed.
fn edit_settings_in(path: &std::path::Path, edit: impl FnOnce(&mut serde_json::Map<String, Value>)) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| format!("{} has no folder", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create {} failed: {e}", dir.display()))?;
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".settings.lock"))
        .map_err(|e| format!("opening the lock of {} failed: {e}", path.display()))?;
    lock.lock().map_err(|e| format!("locking {} failed: {e}", path.display()))?;
    let mut settings = match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => map,
            Ok(_) => return Err(format!("{} is not a JSON object; left unchanged", path.display())),
            Err(e) => return Err(format!("{} is not valid JSON ({e}); left unchanged", path.display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(e) => return Err(format!("reading {} failed ({e}); left unchanged", path.display())),
    };
    let before = settings.clone();
    edit(&mut settings);
    if settings == before {
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&Value::Object(settings)).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(path, &text)
}

/// BC Agents' status plugin for opencode and extension for Pi; `status_script` puts the bca path in.
pub const OPENCODE_PLUGIN: &str = include_str!("../integrations/opencode/bca-status.js");
pub const PI_EXTENSION: &str = include_str!("../integrations/pi/bca-status.mjs");

/// `template` with `"__BCA_BIN__"` replaced by `bca` as a JavaScript string.
pub fn status_script(template: &str, bca: &str) -> String {
    let literal = serde_json::to_string(bca).unwrap_or_else(|_| "\"bca\"".into());
    template.replace("\"__BCA_BIN__\"", &literal)
}

/// The `OPENCODE_CONFIG_CONTENT` that adds BC Agents' status plugin. opencode loads it after the user's global and
/// project configs and merges it in (its `plugin` list is appended to theirs), so nothing of theirs is replaced or
/// written. Absolute paths are taken as local plugin files.
/// The MCP servers (`mcp::for_dir`) are added the same way.
pub fn opencode_config_content(plugin: &str, mcp: Option<&Servers>) -> String {
    let mut config = json!({ "plugin": [plugin] });
    if let Some(mcp) = mcp {
        config["mcp"] = crate::mcp::opencode_mcp(mcp);
    }
    config.to_string()
}

/// The words a row's hook style puts after the program. `hook_file` is what `write_claude_hooks` returned.
/// Claude's `--mcp-config` takes several values, so it goes before `--settings`, which ends the list.
fn hook_words(spec: &AgentSpec, bca: &str, hook_file: &str, perms: Permissions, mcp: Option<&Servers>) -> Vec<String> {
    match spec.hooks {
        Hooks::ClaudeSettings => {
            let mut words = Vec::new();
            if let Some(mcp) = mcp.filter(|_| spec.kind == Kind::Claude) {
                words.extend(["--mcp-config".to_string(), sh_quote(&crate::mcp::claude_config_arg(mcp))]);
            }
            words.extend(["--settings".to_string(), sh_quote(hook_file)]);
            words
        }
        Hooks::Codex => codex_flags(bca, perms, mcp),
        Hooks::PiExtension => vec!["--extension".to_string(), sh_quote(hook_file)],
        Hooks::KimiConfig | Hooks::AntigravityHooksJson | Hooks::OpencodePlugin | Hooks::None => Vec::new(),
    }
}

/// `NAME='value'` words before the program: opencode's plugin, and any environment the permission choice sets.
fn env_words(spec: &AgentSpec, hook_file: &str, perms: Permissions, mcp: Option<&Servers>) -> Vec<String> {
    let mut words = Vec::new();
    if spec.hooks == Hooks::OpencodePlugin {
        words.push(format!("OPENCODE_CONFIG_CONTENT={}", sh_quote(&opencode_config_content(hook_file, mcp))));
    }
    if perms == Permissions::Bypass {
        words.extend(spec.bypass_env.iter().map(|(name, value)| format!("{name}={}", sh_quote(value))));
    }
    words
}

fn permission_words(spec: &AgentSpec, perms: Permissions) -> impl Iterator<Item = String> {
    let args = if perms == Permissions::Bypass { spec.bypass_args } else { spec.own_args };
    args.iter().map(|a| sh_word(a))
}

/// The full launch command handed to tmux (and on to the shell). Each agent's flags come from
/// `agents_spec::AGENTS`; Codex's are built here (see `codex_flags`).
/// `claude_settings` is the file `write_claude_hooks` wrote for this kind: Claude's settings, the Pi extension,
/// the opencode plugin (Kimi and Antigravity take none on the command line).
pub fn agent_command(kind: Kind, command: &str, bca: &str, claude_settings: &str, extra: &[String], perms: Permissions) -> String {
    agent_command_with(kind, command, bca, claude_settings, extra, perms, None, None)
}

/// What a launch of `command` (recorded as `kind`) starts. `agent_command_with` builds its command line from this,
/// and `bca new` checks the same program is there before it starts anything (`commands::missing_agent`).
pub enum Launched {
    /// `terminal`: the user's login shell.
    Shell,
    /// A table row: its `commands[0]`, or for `Launch::Bca` rows BC Agents' own launcher (`bca stepfun`, `bca qwen`).
    Table(&'static AgentSpec),
    /// A plain agent: its table row's program, an agents.json entry's command and args, or the command as given.
    Plain(String, Vec<String>),
}

pub fn launched(kind: Kind, command: &str, users: Option<&[crate::user_agents::UserAgent]>) -> Launched {
    match agents_spec::of_kind(kind) {
        Some(spec) => Launched::Table(spec),
        None if command == "terminal" => Launched::Shell,
        None => {
            let (program, own) = match users {
                Some(users) => agents_spec::plain_launch_with(command, users),
                None => agents_spec::plain_launch(command),
            };
            Launched::Plain(program, own)
        }
    }
}

/// `agent_command` with the user's agents (`<BCA_HOME>/agents.json`) already read: a launch that checked `command`
/// against that list resolves it from the same list, so an entry removed in between cannot turn its id into a
/// program name. `None` reads the file now. `mcp` is what `mcp::for_dir` gives (project memory, the user's MCP servers,
/// task sources'), `None` when there are none.
#[allow(clippy::too_many_arguments)]
pub fn agent_command_with(
    kind: Kind,
    command: &str,
    bca: &str,
    claude_settings: &str,
    extra: &[String],
    perms: Permissions,
    users: Option<&[crate::user_agents::UserAgent]>,
    mcp: Option<&Servers>,
) -> String {
    let spec = match launched(kind, command, users) {
        Launched::Table(spec) => spec,
        Launched::Shell => {
            if cfg!(windows) {
                return "& 'powershell.exe' -NoLogo".into();
            }
            let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
            return format!("{} -l", sh_quote(&shell));
        }
        Launched::Plain(program, own) => {
            let mut words = vec![sh_quote(&program)];
            words.extend(own.iter().chain(extra).map(|a| sh_quote(a)));
            return shell_line(&[], &words);
        }
    };
    let env = env_words(spec, claude_settings, perms, mcp);
    let mut words = Vec::new();
    match spec.launch {
        // The launcher (`bca stepfun`, `bca qwen`) sets up the runtime and its hooks.
        Launch::Bca => words.extend([sh_quote(bca), spec.id.to_string()]),
        Launch::Direct | Launch::Bespoke => {
            words.push(sh_quote(spec.commands[0]));
            words.extend(hook_words(spec, bca, claude_settings, perms, mcp));
        }
    }
    // Codex's no-approval flag comes after its hook overrides, inside `codex_flags`.
    if spec.hooks != Hooks::Codex {
        words.extend(permission_words(spec, perms));
    }
    words.extend(extra.iter().map(|a| sh_quote(a)));
    shell_line(&env, &words)
}

/// The chosen model and reasoning effort as each agent's command-line flags (unquoted, for `agent_command`'s extra
/// or `resume_command`). Nothing chosen adds nothing, leaving the CLI's own default. Kimi Code takes no effort on the command line (only /model inside it).
pub fn model_flags(kind: Kind, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    let Some(spec) = agents_spec::of_kind(kind) else { return Vec::new() };
    let mut words = Vec::new();
    if let Some(m) = model {
        words.extend(agents_spec::fill(spec.model_args, "model", m));
    }
    if let Some(e) = effort {
        words.extend(agents_spec::fill(spec.effort_args, "effort", e));
    }
    words
}

/// Resumes an exited session: by `agents_spec`'s `resume_by_id` (such as Claude `--resume <id>`, Kimi/Pi/opencode
/// `--session <id>`), or `resume_latest` without an id (`--continue`; empty starts afresh). Codex uses its `resume`
/// subcommand (`--last` without an id); other commands start again as they were. `pick` is `model_flags`' result,
/// passed again as it was.
#[allow(clippy::too_many_arguments)]
pub fn resume_command(
    kind: Kind,
    command: &str,
    bca: &str,
    claude_settings: &str,
    session_id: Option<&str>,
    pick: &[String],
    perms: Permissions,
    mcp: Option<&Servers>,
) -> String {
    let Some(spec) = agents_spec::of_kind(kind) else {
        return agent_command_with(kind, command, bca, claude_settings, &[], perms, None, mcp);
    };
    if kind == Kind::Codex {
        let mut words = vec![sh_quote(command), sh_quote("resume")];
        words.extend(codex_flags(bca, perms, mcp));
        words.extend(pick.iter().map(|w| sh_quote(w)));
        words.push(sh_quote(session_id.unwrap_or("--last")));
        return shell_line(&[], &words);
    }
    let mut extra = pick.to_vec();
    match session_id {
        Some(id) => extra.extend(agents_spec::fill(spec.resume_by_id, "id", id)),
        None => extra.extend(spec.resume_latest.iter().map(|w| w.to_string())),
    }
    agent_command_with(kind, command, bca, claude_settings, &extra, perms, None, mcp)
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;

    #[test]
    fn own_settings_start_every_agent_without_its_no_approval_flag() {
        let own = Permissions::Own;
        assert_eq!(agent_command(Kind::Claude, "claude", "/s", "/h/claude-hooks.json", &[], own), "'claude' --settings '/h/claude-hooks.json'");
        assert_eq!(agent_command(Kind::CodeBuddy, "codebuddy", "/s", "/h/c.json", &[], own), "'codebuddy' --settings '/h/c.json'");
        assert_eq!(agent_command(Kind::Kimi, "kimi", "/s", "", &[], own), "'kimi'");
        let codex = agent_command(Kind::Codex, "codex", "/s", "", &[], own);
        assert!(codex.contains("hooks.Stop") && !codex.contains("--dangerously"), "{codex}");
        let resumed = resume_command(Kind::Codex, "codex", "/s", "", Some("id-1"), &[], own, None);
        assert!(resumed.ends_with("'id-1'") && !resumed.contains("--dangerously"), "{resumed}");
        assert_eq!(resume_command(Kind::Claude, "claude", "/s", "/h.json", None, &[], own, None), "'claude' --settings '/h.json' '--continue'");
        assert_eq!(agent_command(Kind::Qwen, "qwen", "/s", "", &[], own), "'/s' qwen --approval-mode default");
        assert_eq!(agent_command(Kind::Qwen, "qwen", "/s", "", &[], Permissions::Bypass), "'/s' qwen");
    }

    #[test]
    fn project_memory_reaches_claude_codex_and_opencode_only() {
        let memory = crate::hindsight::Memory { bank: "bca-p-1".into(), endpoint: "http://localhost:8888/mcp/bca-p-1/".into() };
        let servers = Servers(vec![crate::hindsight::server(&memory)]);
        let m = Some(&servers);
        let own = Permissions::Own;
        let claude = agent_command_with(Kind::Claude, "claude", "/s", "/h.json", &[], own, None, m);
        assert_eq!(
            claude,
            r#"'claude' --mcp-config '{"mcpServers":{"hindsight":{"type":"http","url":"http://localhost:8888/mcp/bca-p-1/"}}}' --settings '/h.json'"#
        );
        let resumed = resume_command(Kind::Claude, "claude", "/s", "/h.json", Some("id-1"), &[], own, m);
        assert!(resumed.starts_with("'claude' --mcp-config '") && resumed.ends_with("--settings '/h.json' '--resume' 'id-1'"), "{resumed}");
        let codex = resume_command(Kind::Codex, "codex", "/s", "", Some("id-1"), &[], Permissions::Bypass, m);
        let last = codex.rsplit(" -c ").next().unwrap();
        assert!(last.starts_with(r#"'mcp_servers.hindsight.url="http://localhost:8888/mcp/bca-p-1/"' --dangerously-bypass"#), "{codex}");
        let opencode = agent_command_with(Kind::OpenCode, "opencode", "/s", "/p.js", &[], own, None, m);
        // Compared as JSON: key order depends on serde_json's preserve_order, which other workspace crates turn on.
        let content = opencode.strip_prefix("OPENCODE_CONFIG_CONTENT='").and_then(|r| r.split_once("' ")).map(|(c, _)| c).unwrap();
        let config: Value = serde_json::from_str(content).unwrap();
        assert_eq!(config["mcp"], json!({"hindsight": {"type": "remote", "url": "http://localhost:8888/mcp/bca-p-1/", "enabled": true}}), "{opencode}");
        // CodeBuddy shares Claude's hook style but gets no memory; Kimi has no way in.
        assert_eq!(agent_command_with(Kind::CodeBuddy, "codebuddy", "/s", "/c.json", &[], own, None, m), "'codebuddy' --settings '/c.json'");
        assert_eq!(agent_command_with(Kind::Kimi, "kimi", "/s", "", &[], own, None, m), "'kimi'");
    }

    #[test]
    fn opencode_gets_its_plugin_through_the_environment_and_bypass_through_auto() {
        let plugin = "/h/.bca/opencode/bca-status.js";
        let content = r#"OPENCODE_CONFIG_CONTENT='{"plugin":["/h/.bca/opencode/bca-status.js"]}'"#;
        let pick = model_flags(Kind::OpenCode, Some("anthropic/claude-sonnet-5"), Some("high"));
        assert_eq!(pick, ["-m", "anthropic/claude-sonnet-5"]);
        let bypass = agent_command(Kind::OpenCode, "opencode", "/s", plugin, &pick, Permissions::Bypass);
        // --auto approves everything the user has not explicitly denied; their `deny` rules still hold.
        assert_eq!(bypass, format!("{content} 'opencode' --auto '-m' 'anthropic/claude-sonnet-5'"));
        let own = agent_command(Kind::OpenCode, "opencode", "/s", plugin, &[], Permissions::Own);
        assert_eq!(own, format!("{content} 'opencode'"));
        let by_id = resume_command(Kind::OpenCode, "opencode", "/s", plugin, Some("ses_9"), &pick, Permissions::Own, None);
        assert_eq!(by_id, format!("{content} 'opencode' '-m' 'anthropic/claude-sonnet-5' '--session' 'ses_9'"));
        let latest = resume_command(Kind::OpenCode, "opencode", "/s", plugin, None, &[], Permissions::Own, None);
        assert_eq!(latest, format!("{content} 'opencode' '--continue'"));
        assert_eq!(Kind::of_command("opencode"), Kind::OpenCode);
        // A path with a quote or space survives JSON and the shell.
        let odd = opencode_config_content("/a b/it's.js", None);
        assert_eq!(serde_json::from_str::<Value>(&odd).unwrap()["plugin"][0], "/a b/it's.js");
    }

    #[test]
    fn pi_runs_the_users_pi_with_bcas_extension_and_ignores_the_permission_switch() {
        let ext = "/h/.bca/pi/bca-status.mjs";
        let pick = model_flags(Kind::Pi, Some("anthropic/claude-sonnet-5"), Some("high"));
        assert_eq!(pick, ["--model", "anthropic/claude-sonnet-5", "--thinking", "high"]);
        let bypass = agent_command(Kind::Pi, "pi", "/s", ext, &pick, Permissions::Bypass);
        assert_eq!(bypass, "'pi' --extension '/h/.bca/pi/bca-status.mjs' '--model' 'anthropic/claude-sonnet-5' '--thinking' 'high'");
        assert_eq!(agent_command(Kind::Pi, "pi", "/s", ext, &pick, Permissions::Own), bypass);
        assert!(!bypass.contains("PI_CODING_AGENT_DIR") && !bypass.contains("--no-extensions"));
        let file = "/Users/x/.pi/agent/sessions/--w--/2026 a.jsonl";
        assert_eq!(resume_command(Kind::Pi, "pi", "/s", ext, Some(file), &[], Permissions::Bypass, None),
            format!("'pi' --extension '{ext}' '--session' '{file}'"));
        assert_eq!(resume_command(Kind::Pi, "pi", "/s", ext, None, &[], Permissions::Own, None), format!("'pi' --extension '{ext}' '--continue'"));
        assert_eq!(Kind::of_command("pi"), Kind::Pi);
    }

    #[test]
    fn status_scripts_get_this_bca_as_a_javascript_string() {
        for template in [OPENCODE_PLUGIN, PI_EXTENSION] {
            let script = status_script(template, "/a \"b\"/bca");
            assert!(script.contains(r#"const BCA = "/a \"b\"/bca";"#), "{script}");
            assert!(!script.contains("__BCA_BIN__"));
            assert!(script.contains("BCA_ID") && script.contains("BCA_STATUS_OWNER"));
        }
        assert!(OPENCODE_PLUGIN.contains(r#"["hook", "opencode", event]"#));
        assert!(PI_EXTENSION.contains(r#"["hook", "pi", event]"#));
    }

    #[test]
    fn the_table_keeps_the_codex_bypass_flag_it_documents() {
        assert_eq!(agents_spec::of_kind(Kind::Codex).unwrap().bypass_args, [CODEX_BYPASS]);
        assert_eq!(resume_command(Kind::Antigravity, "agy", "/s", "", None, &[], Permissions::Bypass, None), "BCA_ANTIGRAVITY_BYPASS='1' 'agy'");
        assert_eq!(resume_command(Kind::Antigravity, "agy", "/s", "", None, &[], Permissions::Own, None), "'agy'");
        assert_eq!(resume_command(Kind::Antigravity, "antigravity", "/s", "", Some("c-1"), &[], Permissions::Bypass, None), "BCA_ANTIGRAVITY_BYPASS='1' 'agy' '--conversation' 'c-1'");
        assert_eq!(resume_command(Kind::Qwen, "qwen", "/s", "", None, &[], Permissions::Bypass, None), "'/s' qwen");
        assert_eq!(resume_command(Kind::Qwen, "qwen", "/s", "", Some("q1"), &[], Permissions::Own, None), "'/s' qwen --approval-mode default '--resume' 'q1'");
        assert!(agent_command(Kind::Other, "terminal", "/s", "", &[], Permissions::Bypass).ends_with(" -l"));
    }

    fn temp_home(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-perms-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn settings(home: &std::path::Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(home.join("settings.json")).unwrap()).unwrap()
    }

    #[test]
    fn a_fresh_install_is_asked_and_starts_with_own_until_it_answers() {
        for (tag, prepare) in [("missing", None), ("empty", Some(&[][..])), ("hidden", Some(&[".DS_Store"][..])), ("cli", Some(&["app"][..]))] {
            let home = temp_home(tag);
            if let Some(entries) = prepare {
                std::fs::create_dir_all(&home).unwrap();
                for e in entries {
                    std::fs::create_dir_all(home.join(e)).unwrap();
                }
            }
            assert_eq!(settle_permissions_in(&home), None, "{tag}");
            assert_eq!(settings(&home), json!({"permissions_ask": true}), "{tag}");
            // Later writes (guide_done, the shell PATH cache, agent records) do not turn it into an old home.
            save_setting_in(&home.join("settings.json"), "guide_done", json!(true)).unwrap();
            std::fs::create_dir_all(home.join("agents")).unwrap();
            std::fs::write(home.join("shell-path"), "/bin").unwrap();
            assert_eq!(settle_permissions_in(&home), None, "{tag}");
            assert_eq!(settle_permissions_in(&home).unwrap_or_default(), Permissions::Own, "{tag}");
            // Answering saves the choice and drops the marker, keeping the other settings.
            save_permissions_in(&home.join("settings.json"), Permissions::Bypass).unwrap();
            assert_eq!(settle_permissions_in(&home), Some(Permissions::Bypass), "{tag}");
            assert_eq!(settings(&home), json!({"guide_done": true, "agent_permissions": "bypass"}), "{tag}");
            std::fs::remove_dir_all(&home).unwrap();
        }
    }

    #[test]
    fn a_home_used_by_an_earlier_version_keeps_bypass_without_asking() {
        for (tag, file) in [("agents", "agents/claude-x.json"), ("settings", "settings.json"), ("cache", "shell-path")] {
            let home = temp_home(tag);
            std::fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
            std::fs::write(home.join(file), if file == "settings.json" { r#"{"guide_done": true}"# } else { "{}" }).unwrap();
            assert_eq!(settle_permissions_in(&home), Some(Permissions::Bypass), "{tag}");
            assert_eq!(settings(&home)["agent_permissions"], json!("bypass"), "{tag}");
            assert!(settings(&home).get("permissions_ask").is_none(), "{tag}");
            // Saved now, so emptying the home later does not change it.
            std::fs::remove_dir_all(home.join("agents")).ok();
            std::fs::remove_file(home.join("shell-path")).ok();
            assert_eq!(settle_permissions_in(&home), Some(Permissions::Bypass), "{tag}");
            std::fs::remove_dir_all(&home).unwrap();
        }
    }

    #[test]
    fn a_saved_choice_wins_and_an_unreadable_file_is_left_alone() {
        let home = temp_home("saved");
        std::fs::create_dir_all(&home).unwrap();
        let path = home.join("settings.json");
        std::fs::write(&path, r#"{"other": 1, "agent_permissions": "own"}"#).unwrap();
        assert_eq!(settle_permissions_in(&home), Some(Permissions::Own));
        save_permissions_in(&path, Permissions::Bypass).unwrap();
        assert_eq!(settings(&home), json!({"other": 1, "agent_permissions": "bypass"}));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_damaged_or_unknown_setting_starts_agents_with_their_own_prompts() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("damaged");
        std::fs::create_dir_all(home.join("agents")).unwrap();
        let path = home.join("settings.json");
        for text in ["not json", "", r#"{"agent_permissions": "bypass""#, "[]", "null",
            r#"{"agent_permissions": "yolo"}"#, r#"{"agent_permissions": true}"#, r#"{"agent_permissions": null}"#] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(settle_permissions_in(&home), Some(Permissions::Own), "{text:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{text:?} is left as it was");
        }
        // Present but unreadable (not a permission to read, or not a file).
        std::fs::write(&path, r#"{"agent_permissions": "bypass"}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&path).is_err() {
            assert_eq!(settle_permissions_in(&home), Some(Permissions::Own));
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(settle_permissions_in(&home), Some(Permissions::Own));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_is_never_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("unreadable-write");
        std::fs::create_dir_all(&home).unwrap();
        let path = home.join("settings.json");
        type Writer<'a> = &'a dyn Fn() -> Result<(), String>;
        let writers: [(&str, Writer); 4] = [
            ("memory", &|| save_setting_in(&path, "memory", json!({"enabled": true}))),
            ("permissions", &|| save_permissions_in(&path, Permissions::Bypass)),
            ("guide_done", &|| save_setting_in(&path, "guide_done", json!(true))),
            ("remove", &|| remove_setting_in(&path, ASK_KEY)),
        ];
        for text in ["not json", "", "[]", "null", r#"{"agent_permissions": "own""#] {
            for (name, write) in &writers {
                std::fs::write(&path, text).unwrap();
                assert!(write().is_err(), "{name} on {text:?} reports the error");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{name} leaves {text:?} as it was");
            }
        }
        let valid = r#"{"agent_permissions": "own", "permissions_ask": true}"#;
        for (name, write) in &writers {
            std::fs::write(&path, valid).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).unwrap();
            let unreadable = std::fs::read_to_string(&path).is_err();
            let result = write();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            if unreadable {
                assert!(result.is_err(), "{name} on a write-only file reports the error");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), valid, "{name} keeps a write-only file");
            }
        }
        std::fs::remove_file(&path).unwrap();
        save_setting_in(&path, "guide_done", json!(true)).expect("a missing file counts as empty");
        assert_eq!(settings(&home), json!({"guide_done": true}));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn writers_running_at_once_keep_each_other_s_changes() {
        let home = temp_home("concurrent");
        std::fs::create_dir_all(&home).unwrap();
        let path = home.join("settings.json");
        for round in 0..60 {
            std::fs::write(&path, r#"{"other": 1}"#).unwrap();
            let start = std::sync::Barrier::new(3);
            std::thread::scope(|s| {
                s.spawn(|| { start.wait(); save_setting_in(&path, "memory", json!({"enabled": true})).unwrap() });
                s.spawn(|| { start.wait(); save_permissions_in(&path, Permissions::Bypass).unwrap() });
                s.spawn(|| { start.wait(); save_setting_in(&path, "guide_done", json!(true)).unwrap() });
            });
            assert_eq!(settings(&home), json!({"other": 1, "memory": {"enabled": true}, "agent_permissions": "bypass", "guide_done": true}), "round {round}");
        }
        std::fs::remove_file(&path).unwrap();
        assert!(home.join(".settings.lock").is_file());
        assert!(!used_before(&home), "the hidden lock file does not count as an earlier version's use");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn guide_done_is_kept_beside_the_permission_choice() {
        let dir = std::env::temp_dir().join(format!("bca-guide-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert!(!guide_done_in(&path));
        save_permissions_in(&path, Permissions::Own).unwrap();
        assert!(!guide_done_in(&path));
        save_setting_in(&path, "guide_done", json!(true)).unwrap();
        assert!(guide_done_in(&path));
        assert_eq!(settle_permissions_in(&dir), Some(Permissions::Own));
        std::fs::write(&path, r#"{"guide_done": "yes"}"#).unwrap();
        assert!(!guide_done_in(&path));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shown_roles_are_undecided_until_saved_and_an_empty_choice_stays_empty() {
        let dir = std::env::temp_dir().join(format!("bca-roles-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert_eq!(shown_roles_in(&path), Ok(None), "no file");
        save_setting_in(&path, "guide_done", json!(true)).unwrap();
        assert_eq!(shown_roles_in(&path), Ok(None), "not decided yet");
        save_setting_in(&path, "shown_roles", json!([])).unwrap();
        assert_eq!(shown_roles_in(&path), Ok(Some(vec![])), "a new user's empty My Bots is a decision");
        save_setting_in(&path, "shown_roles", json!(["pm", "daily"])).unwrap();
        assert_eq!(shown_roles_in(&path), Ok(Some(vec!["pm".to_string(), "daily".to_string()])));
        assert!(guide_done_in(&path), "the other settings stay");
        for bad in [json!("pm"), json!([1]), json!(null), json!({"pm": true})] {
            save_setting_in(&path, "shown_roles", bad.clone()).unwrap();
            assert_eq!(shown_roles_in(&path), Ok(None), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_is_an_error_not_an_undecided_choice() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bca-roles-unreadable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        for text in ["not json", "[]", r#"{"shown_roles": []"#] {
            std::fs::write(&path, text).unwrap();
            assert!(shown_roles_in(&path).is_err(), "{text:?}");
        }
        std::fs::write(&path, r#"{"shown_roles": []}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).unwrap();
        let unreadable = std::fs::read_to_string(&path).is_err();
        let read = shown_roles_in(&path);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        if unreadable { assert!(read.is_err()); }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stepfun_uses_the_bca_launcher_and_resumes_the_exact_session() {
        assert_eq!(Kind::of_command("stepfun"), Kind::StepFun);
        let pick = model_flags(Kind::StepFun, Some("step-5-preview"), Some("high"));
        assert_eq!(pick, ["--model", "step-5-preview"]);
        assert_eq!(agent_command(Kind::StepFun, "stepfun", "/a path/bca", "", &pick, Permissions::Bypass),
            "'/a path/bca' stepfun '--model' 'step-5-preview'");
        assert_eq!(resume_command(Kind::StepFun, "stepfun", "/bca", "", Some("/sessions/one task.jsonl"), &pick, Permissions::Bypass, None),
            "'/bca' stepfun '--model' 'step-5-preview' '--session' '/sessions/one task.jsonl'");
    }

    #[test]
    fn antigravity_hook_group_preserves_other_integrations_and_is_idempotent() {
        let user = r#"{"orca-status":{"enabled":false,"Stop":[{"command":"keep me"}]}}"#;
        let changed = antigravity_config(user, "/a path/bca").unwrap().unwrap();
        let v: Value = serde_json::from_str(&changed).unwrap();
        assert_eq!(v["orca-status"], serde_json::from_str::<Value>(user).unwrap()["orca-status"]);
        let group = &v["bca-status"];
        assert!(group["PreInvocation"][0]["command"].as_str().unwrap().contains("hook antigravity PreInvocation"));
        assert_eq!(group["PreToolUse"][0]["matcher"], "*");
        let cmd = group["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap();
        assert!(cmd.contains("BCA_ID") && cmd.contains("BCA_HOME"));
        assert!(cmd.contains("decision") && cmd.contains("allow") && cmd.contains(ANTIGRAVITY_BYPASS_ENV));
        assert!(!cmd.contains("auto_approve"));
        assert_eq!(antigravity_config(&changed, "/a path/bca").unwrap(), None);
        assert!(antigravity_config("[]", "/x").is_err());
        assert!(antigravity_config("not json", "/x").is_err());
    }

    #[test]
    fn sh_quote_handles_quotes_and_spaces() {
        assert_eq!(sh_quote("abc"), "'abc'");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote("中文 目录"), "'中文 目录'");
    }

    #[test]
    fn sh_word_quotes_only_when_needed() {
        assert_eq!(sh_word("/Users/e/.cargo/bin/bca"), "/Users/e/.cargo/bin/bca");
        assert_eq!(sh_word("/Users/my dir/bca"), "'/Users/my dir/bca'");
    }

    #[test]
    fn tmux_dq_escapes() {
        assert_eq!(tmux_dq("a\"b\\c$d"), "\"a\\\"b\\\\c\\$d\"");
    }

    #[test]
    fn codex_overrides_exact_text_and_order() {
        let got = codex_overrides("/opt/bca");
        let want = [
            r#"hooks.SessionStart=[{hooks=[{type="command",command="/opt/bca hook codex SessionStart"}]}]"#,
            r#"hooks.UserPromptSubmit=[{hooks=[{type="command",command="/opt/bca hook codex UserPromptSubmit"}]}]"#,
            r#"hooks.PermissionRequest=[{hooks=[{type="command",command="/opt/bca hook codex PermissionRequest"}]}]"#,
            r#"hooks.PostToolUse=[{hooks=[{type="command",command="/opt/bca hook codex PostToolUse"}]}]"#,
            r#"hooks.Stop=[{hooks=[{type="command",command="/opt/bca hook codex Stop"}]}]"#,
            r#"hooks.Interrupt=[{hooks=[{type="command",command="/opt/bca hook codex Interrupt"}]}]"#,
            r#"hooks.SessionEnd=[{hooks=[{type="command",command="/opt/bca hook codex SessionEnd"}]}]"#,
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn codex_override_escapes_backslash_and_quote_in_toml() {
        // A space in the path -> shell quoting first; " and \ -> TOML escaping on top
        let got = codex_overrides("/x/a\"b\\c d/bca");
        // shell layer: '/x/a"b\c d/bca' hook codex Stop
        // TOML layer: " → \"  \ → \\
        let want_stop = r#"hooks.Stop=[{hooks=[{type="command",command="'/x/a\"b\\c d/bca' hook codex Stop"}]}]"#;
        assert_eq!(got[4], want_stop);
    }

    #[test]
    fn codex_toml_value_roundtrips_for_tricky_command() {
        // Take what is inside command="..." and undo the TOML basic string rules by hand: it should be the original command
        let got = codex_overrides("/x/a\"b\\c d/bca");
        let s = &got[0];
        let start = s.find("command=\"").unwrap() + "command=\"".len();
        let end = s.rfind("\"}]}]").unwrap();
        let mut decoded = String::new();
        let mut chars = s[start..end].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                decoded.push(chars.next().unwrap());
            } else {
                decoded.push(c);
            }
        }
        assert_eq!(decoded, "'/x/a\"b\\c d/bca' hook codex SessionStart");
    }

    #[test]
    fn claude_hooks_json_structure() {
        let v = claude_hooks_json("/opt/bca");
        let hooks = v["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), 7);
        for ev in ["SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "Stop", "SessionEnd"] {
            let groups = hooks[ev].as_array().unwrap_or_else(|| panic!("missing {ev}"));
            assert_eq!(groups.len(), 1, "{ev}");
            let inner = groups[0]["hooks"].as_array().unwrap();
            assert_eq!(inner.len(), 1);
            assert_eq!(inner[0]["type"], "command");
            assert_eq!(inner[0]["command"], format!("/opt/bca hook claude {ev}"));
            // Every tool calls back, not only AskUserQuestion: a tool starting is how a woken agent shows it works.
            assert!(groups[0].get("matcher").is_none(), "{ev} should have no matcher");
        }
        assert!(hooks.get("Interrupt").is_none());
    }

    #[test]
    fn claude_command_has_settings() {
        let c = agent_command(Kind::Claude, "claude", "/opt/bca", "/h/claude-hooks.json", &["--resume".to_string()], Permissions::Bypass);
        assert_eq!(c, "'claude' --settings '/h/claude-hooks.json' --dangerously-skip-permissions '--resume'");
    }

    #[test]
    fn codex_command_has_seven_c_flags_in_order() {
        let c = agent_command(Kind::Codex, "codex", "/opt/bca", "", &[], Permissions::Bypass);
        assert!(c.starts_with("'codex' -c 'hooks.SessionStart="));
        assert_eq!(c.matches(" -c ").count(), 7);
        assert!(c.ends_with("hook codex SessionEnd\"}]}]' --dangerously-bypass-approvals-and-sandbox"));
        assert!(!c.contains("bypass-hook-trust"));
    }

    #[test]
    fn a_checked_user_agent_launches_from_the_list_it_was_checked_against() {
        use crate::user_agents::UserAgent;
        let users = [UserAgent { id: "mybot".into(), label: "My Bot".into(), command: "/opt/my bot/run".into(), args: vec!["--foo".into()], install_url: None }];
        // Whatever agents.json holds now (this test does not write one), the snapshot decides.
        let c = agent_command_with(Kind::Other, "mybot", "/s", "", &[], Permissions::Bypass, Some(&users), None);
        assert_eq!(c, "'/opt/my bot/run' '--foo'");
        assert_eq!(agent_command_with(Kind::Other, "mybot", "/s", "", &[], Permissions::Bypass, Some(&[]), None), "'mybot'");
    }

    #[test]
    fn other_command_is_plain_with_quoted_args() {
        let c = agent_command(Kind::Other, "sh", "/opt/bca", "", &["-c".to_string(), "sleep 600".to_string()], Permissions::Bypass);
        assert_eq!(c, "'sh' '-c' 'sleep 600'");
    }

    #[test]
    fn extra_plain_agents_start_and_resume_as_their_program() {
        for id in ["aider", "cursor-agent", "copilot"] {
            assert_eq!(Kind::of_command(id), Kind::Other);
            for perms in [Permissions::Bypass, Permissions::Own] {
                assert_eq!(agent_command(Kind::Other, id, "/s", "", &[], perms), format!("'{id}'"));
                assert_eq!(resume_command(Kind::Other, id, "/s", "", Some("x"), &[], perms, None), format!("'{id}'"));
            }
            assert!(model_flags(Kind::Other, Some("m"), Some("high")).is_empty());
        }
    }

    #[test]
    fn claude_resume_with_and_without_session_id() {
        let with = resume_command(Kind::Claude, "claude", "/opt/bca", "/h/claude-hooks.json", Some("abc-123"), &[], Permissions::Bypass, None);
        assert_eq!(with, "'claude' --settings '/h/claude-hooks.json' --dangerously-skip-permissions '--resume' 'abc-123'");
        let without = resume_command(Kind::Claude, "claude", "/opt/bca", "/h/claude-hooks.json", None, &[], Permissions::Bypass, None);
        assert_eq!(without, "'claude' --settings '/h/claude-hooks.json' --dangerously-skip-permissions '--continue'");
    }

    #[test]
    fn codebuddy_runs_like_claude_with_its_own_hooks_label() {
        let c = agent_command(Kind::CodeBuddy, "codebuddy", "/opt/bca", "/h/codebuddy-hooks.json", &[], Permissions::Bypass);
        assert_eq!(c, "'codebuddy' --settings '/h/codebuddy-hooks.json' --dangerously-skip-permissions");
        let with = resume_command(Kind::CodeBuddy, "codebuddy", "/opt/bca", "/h/codebuddy-hooks.json", Some("s-1"), &[], Permissions::Bypass, None);
        assert_eq!(with, "'codebuddy' --settings '/h/codebuddy-hooks.json' --dangerously-skip-permissions '--resume' 's-1'");
        let hooks = codebuddy_hooks_json("/opt/bca").to_string();
        assert!(hooks.contains("hook codebuddy PermissionRequest"));
        assert!(!hooks.contains("hook claude"));
        assert_eq!(Kind::of_command("codebuddy"), Kind::CodeBuddy);
        assert_eq!(serde_json::to_value(Kind::CodeBuddy).unwrap(), "codebuddy");
    }

    #[test]
    fn kimi_config_keeps_the_users_settings_and_hooks_and_adds_bcas() {
        let user = r#"default_model = "kimi-code/k3"
hooks = [{ event = "Stop", command = "say done" }]

[models."kimi-code/k3"]
provider = "managed:kimi-code"
model = "k3"
"#;
        let text = kimi_config(user, "/opt/bca").unwrap().unwrap();
        let v: toml::Table = text.parse().unwrap();
        assert_eq!(v["default_model"].as_str(), Some("kimi-code/k3"));
        assert_eq!(v["models"]["kimi-code/k3"]["model"].as_str(), Some("k3"));
        let hooks = v["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 11);
        assert_eq!(hooks[0]["command"].as_str(), Some("say done"));
        let ours: Vec<&str> = hooks[1..].iter().map(|h| h["event"].as_str().unwrap()).collect();
        assert_eq!(ours, KIMI_EVENTS);
        assert!(ours.contains(&"PermissionRequest") && ours.contains(&"Interrupt"));
        assert_eq!(hooks[1]["command"].as_str(), Some("/opt/bca hook kimi SessionStart"));
        assert!(hooks[1].get("matcher").is_none());
        assert_eq!(hooks[3]["matcher"].as_str(), Some("^AskUserQuestion$"));
        assert_eq!(kimi_config("", "/opt/bca").unwrap().unwrap().parse::<toml::Table>().unwrap()["hooks"].as_array().unwrap().len(), 10);
        assert!(kimi_config("not = [toml", "/opt/bca").is_err());
        // Already in place: nothing to write. A moved bca: its old hooks are replaced, the user's stays.
        assert_eq!(kimi_config(&text, "/opt/bca").unwrap(), None);
        let saved_by_kimi = text.replace("event = \"SessionStart\"", "event = \"SessionStart\"\nmatcher = \"\"\ntimeout = 30");
        assert_ne!(saved_by_kimi, text);
        assert_eq!(kimi_config(&saved_by_kimi, "/opt/bca").unwrap(), None);
        let moved: toml::Table = kimi_config(&text, "/new/bca").unwrap().unwrap().parse().unwrap();
        let hooks = moved["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 11);
        assert_eq!(hooks[0]["command"].as_str(), Some("say done"));
        assert_eq!(hooks[1]["command"].as_str(), Some("/new/bca hook kimi SessionStart"));
    }

    #[test]
    fn kimi_starts_kimi_code_in_yolo_and_resumes_by_session() {
        let c = agent_command(Kind::Kimi, "kimi-cli", "/opt/bca", "/h/kimi.toml", &model_flags(Kind::Kimi, Some("kimi-code/k3"), Some("high")), Permissions::Bypass);
        assert_eq!(c, "'kimi' --yolo '--model' 'kimi-code/k3'");
        let r = resume_command(Kind::Kimi, "kimi", "/opt/bca", "/h/kimi.toml", Some("session_1377-abc"), &[], Permissions::Bypass, None);
        assert_eq!(r, "'kimi' --yolo '--session' 'session_1377-abc'");
        let last = resume_command(Kind::Kimi, "kimi", "/opt/bca", "/h/kimi.toml", None, &[], Permissions::Bypass, None);
        assert!(last.ends_with("--yolo '--continue'"), "{last}");
        assert!(model_flags(Kind::Kimi, None, Some("max")).is_empty());
        assert_eq!(Kind::of_command("kimi"), Kind::Kimi);
    }

    #[test]
    fn picked_model_and_effort_reach_each_cli_and_survive_resume() {
        let claude = model_flags(Kind::Claude, Some("claude-sonnet-5-5"), Some("high"));
        assert_eq!(claude, ["--model", "claude-sonnet-5-5", "--effort", "high"]);
        let c = resume_command(Kind::Claude, "claude", "/opt/bca", "/h/c.json", Some("abc"), &claude, Permissions::Bypass, None);
        assert!(c.ends_with("'--model' 'claude-sonnet-5-5' '--effort' 'high' '--resume' 'abc'"), "{c}");
        let codex = model_flags(Kind::Codex, Some("gpt-6-luna"), Some("low"));
        assert_eq!(codex, ["-m", "gpt-6-luna", "-c", "model_reasoning_effort=\"low\""]);
        let r = resume_command(Kind::Codex, "codex", "/opt/bca", "", Some("019a"), &codex, Permissions::Bypass, None);
        assert!(r.ends_with("'-m' 'gpt-6-luna' '-c' 'model_reasoning_effort=\"low\"' '019a'"), "{r}");
        assert!(model_flags(Kind::Claude, None, None).is_empty());
        assert!(model_flags(Kind::Other, Some("x"), Some("y")).is_empty());
    }

    #[test]
    fn codex_resume_keeps_the_seven_overrides_in_order() {
        let fresh = agent_command(Kind::Codex, "codex", "/opt/bca", "", &[], Permissions::Bypass);
        let overrides = fresh.strip_prefix("'codex' ").unwrap();
        let with = resume_command(Kind::Codex, "codex", "/opt/bca", "", Some("019a-xyz"), &[], Permissions::Bypass, None);
        assert_eq!(with, format!("'codex' 'resume' {overrides} '019a-xyz'"));
        let without = resume_command(Kind::Codex, "codex", "/opt/bca", "", None, &[], Permissions::Bypass, None);
        assert_eq!(without, format!("'codex' 'resume' {overrides} '--last'"));
        assert!(with.contains(" --dangerously-bypass-approvals-and-sandbox '019a-xyz'"));
        assert!(!with.contains("bypass-hook-trust"));
    }

    #[test]
    fn other_resume_reopens_plain_command() {
        assert_eq!(resume_command(Kind::Other, "gemini", "/opt/bca", "", Some("ignored"), &[], Permissions::Bypass, None), "'gemini'");
    }
}
