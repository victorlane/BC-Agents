//! `bca added`: a read-only inventory of what BC Agents adds to agent launches and conversations, for the home the
//! CLI selected. No setup, hooks, agents, memory server or login shell run.
use crate::agent::{Kind, Res, bca_home};
use crate::{agents_spec, app_session, checkpoint, clis, commands, hindsight, hook, launch, user_agents};
use serde::Serialize;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: bca added [--context] [--json]\n  List generated files, hooks in user settings, default launch commands, the project memory and checkpoints BC Agents adds, and the notes it injects. Use --context for the full static notes. Defaults to the desktop home. Set BCA_HOME for another workbench. Project memory is reported for the current folder.";

#[derive(Serialize)]
struct Report {
    home: PathBuf,
    permissions: launch::Permissions,
    own_files: Vec<File>,
    your_files: Vec<UserFile>,
    agent_definitions: File,
    launches: Vec<Launch>,
    /// The current folder's project memory; `None` while memory is off.
    memory: Option<MemoryReport>,
    checkpoints: Checkpoints,
    context: Vec<Note>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct File { path: PathBuf, present: bool, purpose: &'static str }

impl File {
    fn new(path: PathBuf, purpose: &'static str) -> Self {
        Self { present: path.is_file(), path, purpose }
    }
}

#[derive(Serialize)]
struct UserFile {
    path: PathBuf,
    hooks: &'static str,
    backup: PathBuf,
    backup_present: bool,
    remove: &'static str,
}

#[derive(Serialize)]
struct Launch { agent: String, command: String }

/// The memory MCP server a launch in `project` gets, and how each agent is given it.
#[derive(Serialize)]
struct MemoryReport {
    project: PathBuf,
    bank: String,
    endpoint: String,
    servers: Vec<McpServer>,
}

#[derive(Serialize)]
struct McpServer { agent: &'static str, added: String }

/// What the status hook does when a turn ends.
#[derive(Serialize)]
struct Checkpoints { dir: PathBuf, present: bool, when: String }

#[derive(Serialize)]
struct Note {
    when: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

fn kimi_hooks(text: &str, bca: &str) -> Option<bool> {
    let table: toml::Table = text.parse().ok()?;
    let Some(hooks) = table.get("hooks") else { return Some(false) };
    Some(hooks.as_array()?.iter().any(|hook| {
        let (Some(event), Some(command)) = (hook.get("event").and_then(toml::Value::as_str), hook.get("command").and_then(toml::Value::as_str)) else { return false };
        if !launch::KIMI_EVENTS.contains(&event) { return false; }
        let Some(word) = command.strip_suffix(&format!(" hook kimi {event}")) else { return false };
        // Hook writers quote a single executable. Also recognize a previous installation of the CLI.
        let path = unquote_word(word);
        let binary = Path::new(&path);
        launch::sh_word(&path) == word && (path == bca || binary.file_name().is_some_and(|name|
            name == "bca" || Some(name) == Path::new(bca).file_name()))
    }))
}

fn unquote_word(word: &str) -> String {
    word.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')).unwrap_or(word).replace("'\\''", "'")
}

fn antigravity_hooks(text: &str) -> Option<bool> {
    if text.trim().is_empty() { return Some(false); }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let Some(group) = value.as_object()?.get("bca-status") else { return Some(false) };
    Some(group.as_object()?.iter().any(|(event, entries)| {
        let is_hook = |entry: &serde_json::Value| entry["type"] == "command" && entry["command"].as_str()
            .is_some_and(|command| {
                let Some((_, invocation)) = command.split_once("; then ") else { return false };
                let Some((word, _)) = invocation.split_once(&format!(" hook antigravity {event};")) else { return false };
                command == launch::antigravity_hook_command(&unquote_word(word), event)
            });
        entries.as_array().is_some_and(|entries| entries.iter().any(|entry| {
            is_hook(entry) || entry["hooks"].as_array().is_some_and(|hooks| hooks.iter().any(is_hook))
        }))
    }))
}

fn user_file(kind: Kind, detect: impl FnOnce(&str) -> Option<bool>, remove: &'static str) -> UserFile {
    let path = commands::agent_hook_path(kind);
    let hooks = match app_session::read_bounded_record(&path, 4 * 1024 * 1024, "config too large") {
        Ok(bytes) => match std::str::from_utf8(&bytes).ok().and_then(detect) {
            Some(true) => "present", Some(false) => "absent", None => "unknown",
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent",
        Err(_) => "unknown",
    };
    let backup = path.with_added_extension("before-bca");
    UserFile { path, hooks, backup_present: backup.is_file(), backup, remove }
}

/// How `memory`, the project memory of a launch in `cwd`, is added to each agent that takes it.
fn memory_report(memory: &hindsight::Memory, cwd: &Path) -> MemoryReport {
    let servers = vec![
        McpServer { agent: "claude", added: format!("--mcp-config {}", launch::sh_quote(&crate::mcp::claude_config_arg(&hindsight::memory_servers(memory)))) },
        McpServer { agent: "codex", added: format!("-c {}", launch::sh_quote(&hindsight::codex_override(memory))) },
        McpServer { agent: "opencode", added: format!("OPENCODE_CONFIG_CONTENT mcp: {}", hindsight::opencode_mcp(memory)) },
    ];
    MemoryReport { project: hindsight::project_root(cwd), bank: memory.bank.clone(), endpoint: memory.endpoint.clone(), servers }
}

fn collect(context: bool) -> Res<Report> {
    let home = bca_home();
    let user = std::env::var("HOME").unwrap_or_default();
    let socket = std::env::var("BCA_SOCKET").unwrap_or_default();
    let desktop = app_session::app_socket(&socket)
        || (!socket.is_empty() && std::env::var("BCA_APP_SOCKET").ok().as_ref() == Some(&socket))
        || home == Path::new(&user).join(".bca/app");
    let inherited = std::env::var("PATH").unwrap_or_default();
    let path = if desktop {
        let cached = app_session::read_optional_text(&home.join("shell-path")).ok().flatten();
        clis::merge_paths(&[cached.as_deref().unwrap_or("").trim(), &inherited, &clis::fallback_dirs(&user).join(":")])
    } else {
        crate::node_runtime::with_managed(&inherited, &user)
    };
    let path = crate::tmux::without_orca_bin(&path);
    let exe = commands::bca_exe()?;
    let bca = if desktop {
        clis::resolve_bca(std::env::var("BCA_APP_BCA").ok().as_deref(), Some(&exe), &user, &path).unwrap_or_else(|| "bca".into())
    } else {
        exe.to_string_lossy().into_owned()
    };
    let cwd = std::env::current_dir().map_err(|e| format!("Cannot read the current folder: {e}"))?;
    let memory = hindsight::for_dir_in(&home, &cwd.to_string_lossy());

    // Every MCP server a launch here adds, with `${VAR}` left as written and other env and header values hidden.
    let servers = crate::mcp::for_dir_in(&home, &cwd.to_string_lossy(), memory.as_ref(), &|name| Some(format!("${{{name}}}")));
    let servers = Some(servers.redacted()).filter(|s| !s.0.is_empty());
    let permissions = launch::permissions_readonly(&home);
    let (users, warnings) = user_agents::load_from(&user_agents::path_in(&home));
    let mut launches = Vec::new();
    for found in clis::detect_with(&path, &users).into_iter().filter(|f| f.path.is_some()) {
        let spec = agents_spec::AGENTS.iter().find(|s| s.id == found.kind);
        let kind = spec.map_or(Kind::Other, |s| s.kind);
        let command = spec.map_or(found.kind.as_str(), |s| s.commands[0]);
        let settings = commands::agent_hook_path(kind);
        let line = launch::agent_command_with(kind, command, &bca, &settings.to_string_lossy(), &[], permissions, Some(&users), servers.as_ref());
        launches.push(Launch { agent: found.kind, command: line });
    }

    let own_files = vec![
        File::new(commands::agent_hook_path(Kind::Claude), "Claude status hooks and, on desktop, the status line"),
        File::new(home.join("statusline.sh"), "Desktop Claude status line script"),
        File::new(commands::agent_hook_path(Kind::CodeBuddy), "CodeBuddy status hooks"),
        File::new(commands::agent_hook_path(Kind::OpenCode), "opencode status plugin"),
        File::new(commands::agent_hook_path(Kind::Pi), "Pi status extension"),
        File::new(home.join("stepfun/extension.mjs"), "StepFun Pi extension"),
        File::new(home.join("stepfun/catalog.json"), "StepFun model catalog"),
        File::new(home.join("qwen/bca-settings.json"), "Qwen Code settings and status hooks"),
    ];
    let your_files = vec![
        user_file(Kind::Kimi, |s| kimi_hooks(s, &bca), "Remove the Kimi hook entries that call BC Agents."),
        user_file(Kind::Antigravity, antigravity_hooks, "Remove the bca-status group created by BC Agents."),
    ];
    let mut notes = vec![
        Note { when: "Conversation commands accompany the computer guide or a task note.",
            text: context.then(|| hook::talk_note_for(&bca)) },
        Note { when: "Computer guide at the start of a new Claude or Codex session, or on the first prompt of a new Kimi session.",
            text: if context { Some(hook::computer_note()?) } else { None } },
        Note { when: "Task notes are generated per conversation and point to goals/<task>.md. Members receive them at startup, including after clear, compaction or resume for Claude and Codex. Resident roles use instructions in their own folders.",
            text: None },
    ];
    if let Some(memory) = &memory {
        notes.push(Note { when: "Project memory note at the start of a new Claude or Codex session, and after clear, compaction or resume.",
            text: context.then(|| hindsight::session_note(memory)) });
    }
    let checkpoints = checkpoint::root(&home);
    let checkpoints = Checkpoints {
        present: checkpoints.is_dir(),
        dir: checkpoints,
        when: format!("When a turn ends (working, then idle or waiting on you), the status hook saves a checkpoint of the conversation in the background: its working tree as a git bundle, its transcript and where it was. At most one every {} seconds per conversation; each replaces the last. A turn that changed files also leaves a snapshot commit of its folder under {}<conversation>/<n> in that repository (the newest {} per conversation), for the Changes tab and bca changes.", checkpoint::MIN_GAP, crate::changes::PREFIX, crate::changes::KEEP),
    };
    let agent_definitions = File::new(user_agents::path_in(&home), "User-maintained agent definitions");
    let memory = memory.map(|m| memory_report(&m, &cwd));
    Ok(Report { home, permissions, own_files, your_files, agent_definitions, launches, memory, checkpoints, context: notes, warnings })
}

fn state(s: &str) -> &'static str {
    match s {
        "present" => "present", "absent" => "absent", _ => "unknown",
    }
}

fn printable(text: &str) -> String {
    text.chars().map(|ch| if ch.is_control() { ch.escape_default().to_string() } else { ch.to_string() }).collect()
}

fn show_file(out: &mut impl Write, file: &File) -> io::Result<()> {
    writeln!(out, "  [{}] {}  {}", state(if file.present { "present" } else { "absent" }), printable(&file.path.to_string_lossy()), file.purpose)
}

fn show(out: &mut impl Write, report: Report) -> io::Result<()> {
    writeln!(out, "BC Agents home  {}", printable(&report.home.to_string_lossy()))?;
    writeln!(out, "\nGenerated files (their launchers recreate them when needed)")?;
    for file in &report.own_files { show_file(out, file)?; }
    writeln!(out, "\nBC Agents hooks in user settings")?;
    for file in &report.your_files {
        writeln!(out, "  [{}] {}  {}", state(file.hooks), printable(&file.path.to_string_lossy()), file.remove)?;
        if file.backup_present { writeln!(out, "    First backup  {}", printable(&file.backup.to_string_lossy()))?; }
    }
    writeln!(out, "\nCustom agents (remove an entry to stop offering it)")?;
    show_file(out, &report.agent_definitions)?;
    let perms = match report.permissions { launch::Permissions::Own => "own", launch::Permissions::Bypass => "bypass" };
    writeln!(out, "\nDefault launch commands for installed agents ({perms})")?;
    if report.launches.is_empty() { writeln!(out, "  No installed agents found.")?; }
    for launch in report.launches { writeln!(out, "  {}  {}", launch.agent, printable(&launch.command))?; }
    writeln!(out, "\nProject memory (MCP server {})", hindsight::SERVER_NAME)?;
    match report.memory {
        None => writeln!(out, "  Off: no memory server is added to launches.")?,
        Some(memory) => {
            writeln!(out, "  Project {}  bank {}  {}", printable(&memory.project.to_string_lossy()), memory.bank, printable(&memory.endpoint))?;
            for server in memory.servers { writeln!(out, "  {}  {}", server.agent, printable(&server.added))?; }
        }
    }
    writeln!(out, "\nCheckpoints")?;
    writeln!(out, "  [{}] {}", state(if report.checkpoints.present { "present" } else { "absent" }), printable(&report.checkpoints.dir.to_string_lossy()))?;
    writeln!(out, "  {}", report.checkpoints.when)?;
    writeln!(out, "\nStartup notes")?;
    for note in report.context {
        writeln!(out, "  {}", note.when)?;
        if let Some(text) = note.text { writeln!(out, "    {}", printable(&text))?; }
    }
    writeln!(out, "  Starting the agent outside BC Agents omits these launch arguments and startup notes.")?;
    for warning in report.warnings { writeln!(io::stderr().lock(), "bca: {}", printable(&warning))?; }
    Ok(())
}

/// `bca added [--context] [--json]`.
pub fn run(args: &[String]) -> Res<()> {
    let (mut context, mut json) = (false, false);
    for arg in args {
        match arg.as_str() {
            "--context" => context = true,
            "--json" => json = true,
            "-h" | "--help" => return commands::write_report(|out| writeln!(out, "{USAGE}")),
            _ => return Err(format!("Unknown bca added option {arg:?}. {USAGE}")),
        }
    }
    let report = collect(context)?;
    commands::write_report(|out| {
        if json {
            serde_json::to_writer_pretty(&mut *out, &report)?;
            writeln!(out)
        } else {
            show(out, report)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_hooks_are_found_only_in_the_group_bc_agents_writes() {
        assert_eq!(antigravity_hooks(""), Some(false));
        assert_eq!(antigravity_hooks(r#"{"other":{"note":"hook antigravity Stop"}}"#), Some(false));
        assert_eq!(antigravity_hooks("{malformed"), None);
        let ours = launch::antigravity_config("", "/previous app/bca").unwrap().unwrap();
        assert_eq!(antigravity_hooks(&ours), Some(true));
        let mut changed: serde_json::Value = serde_json::from_str(&ours).unwrap();
        for handlers in changed["bca-status"].as_object_mut().unwrap().values_mut() {
            *handlers = serde_json::json!([{"type": "command", "command": "echo hook antigravity Stop;"}]);
        }
        assert_eq!(antigravity_hooks(&changed.to_string()), Some(false));
    }

    #[test]
    fn kimi_hooks_match_this_or_an_earlier_bca() {
        let ours = launch::kimi_config("", "/previous app/bca").unwrap().unwrap();
        assert_eq!(kimi_hooks(&ours, "/Applications/BC Agents.app/bca"), Some(true));
        assert_eq!(kimi_hooks(&launch::kimi_config("", "/opt/other-tool").unwrap().unwrap(), "/opt/bca"), Some(false));
        assert_eq!(kimi_hooks("description = 'hook kimi Stop'", "/opt/bca"), Some(false));
        assert_eq!(kimi_hooks("[broken", "/opt/bca"), None);
    }
}
