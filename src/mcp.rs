//! The MCP servers BC Agents' agents get, in one place.
//!
//! Three kinds reach an agent at its launch, all the same way (`--mcp-config` for Claude Code, `-c mcp_servers.…`
//! for Codex, the `mcp` entry of opencode's `OPENCODE_CONFIG_CONTENT`), and nothing of the user's own configuration
//! is written:
//! - project memory (`hindsight`), while it is on;
//! - the servers the user added to BC Agents (`<BCA_HOME>/mcp.json`), each for every project or for chosen ones;
//! - the server of each task source of the project (`tasksource`), so a worker can read its item.
//!
//! What each agent CLI has configured itself (Claude's `~/.claude.json` and a project's `.mcp.json`, Codex's
//! `~/.codex/config.toml`) is listed read-only by [`configured`]; those files are never written.
//!
//! Env values and headers may say `${VAR}`: it is replaced from the environment at launch (and by Test), so a key
//! can stay out of the file. Values are never printed or logged.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How an agent reaches a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Transport {
    /// A program the agent starts, speaking JSON-RPC on stdin and stdout.
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// A streamable HTTP endpoint.
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
}

impl Transport {
    /// The command line or the address, for lists (never env values or headers).
    pub fn summary(&self) -> String {
        match self {
            Transport::Stdio { command, args, env } => {
                let mut words = vec![command.clone()];
                words.extend(args.iter().cloned());
                let line = words.join(" ");
                if env.is_empty() { line } else { format!("{line}  (env: {})", env.keys().cloned().collect::<Vec<_>>().join(", ")) }
            }
            Transport::Http { url, headers } => {
                if headers.is_empty() { url.clone() } else { format!("{url}  (headers: {})", headers.keys().cloned().collect::<Vec<_>>().join(", ")) }
            }
        }
    }

    /// This transport with every `${VAR}` in env values, headers, arguments and the address replaced.
    ///
    /// # Errors
    /// Names the first variable that is not set (never a value).
    pub fn expanded(&self) -> Result<Transport, String> {
        self.expanded_with(&|name| std::env::var(name).ok())
    }

    fn expanded_with(&self, lookup: &dyn Fn(&str) -> Option<String>) -> Result<Transport, String> {
        let map = |m: &BTreeMap<String, String>| -> Result<BTreeMap<String, String>, String> {
            m.iter().map(|(k, v)| Ok((k.clone(), expand(v, lookup)?))).collect()
        };
        Ok(match self {
            Transport::Stdio { command, args, env } => Transport::Stdio {
                command: expand(command, lookup)?,
                args: args.iter().map(|a| expand(a, lookup)).collect::<Result<_, _>>()?,
                env: map(env)?,
            },
            Transport::Http { url, headers } => Transport::Http { url: expand(url, lookup)?, headers: map(headers)? },
        })
    }
}

/// `text` with each `${NAME}` replaced by `lookup(NAME)`; `$` alone, or `${` without a closing brace, stays.
///
/// # Errors
/// When a named variable is not set.
pub fn expand(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[at..]);
            return Ok(out);
        };
        let name = &after[..end];
        out.push_str(&lookup(name).ok_or_else(|| format!("The environment variable {name} is not set"))?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// One server as an agent gets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    #[serde(flatten)]
    pub transport: Transport,
}

/// The servers one launch adds, in order, names unique.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Servers(pub Vec<Server>);

impl Servers {
    /// Adds `server` unless one of that name is there already (the first wins: memory, then the user's, then sources').
    pub fn push(&mut self, server: Server) {
        if !self.0.iter().any(|s| s.name == server.name) {
            self.0.push(server);
        }
    }
}

impl Servers {
    /// The same servers with each env and header value hidden, except `${VAR}` references: for showing.
    pub fn redacted(&self) -> Servers {
        let hide = |m: &BTreeMap<String, String>| -> BTreeMap<String, String> {
            m.iter()
                .map(|(k, v)| {
                    let shown = if v.starts_with("${") && v.ends_with('}') { v.clone() } else { "<hidden>".to_string() };
                    (k.clone(), shown)
                })
                .collect()
        };
        let servers = self.0.iter().map(|s| {
            let transport = match &s.transport {
                Transport::Stdio { command, args, env } => Transport::Stdio { command: command.clone(), args: args.clone(), env: hide(env) },
                Transport::Http { url, headers } => Transport::Http { url: url.clone(), headers: hide(headers) },
            };
            Server { name: s.name.clone(), transport }
        });
        Servers(servers.collect())
    }
}

/// Claude Code's `--mcp-config` value.
pub fn claude_config(servers: &Servers) -> String {
    let mut all = Map::new();
    for server in &servers.0 {
        let mut entry = Map::new();
        match &server.transport {
            Transport::Http { url, headers } => {
                entry.insert("type".into(), json!("http"));
                entry.insert("url".into(), json!(url));
                if !headers.is_empty() {
                    entry.insert("headers".into(), json!(headers));
                }
            }
            Transport::Stdio { command, args, env } => {
                entry.insert("type".into(), json!("stdio"));
                entry.insert("command".into(), json!(command));
                entry.insert("args".into(), json!(args));
                if !env.is_empty() {
                    entry.insert("env".into(), json!(env));
                }
            }
        }
        all.insert(server.name.clone(), Value::Object(entry));
    }
    json!({ "mcpServers": all }).to_string()
}

/// The word that follows `--mcp-config` on a launch line. POSIX shells pass the JSON through as is. Windows
/// PowerShell 5.1 drops the `"` inside an argument to a native program, so Claude Code would read what is left as a
/// file path; there the JSON goes to a file under `~/.bca/mcp` (named by its contents) and the path is passed.
pub fn claude_config_arg(servers: &Servers) -> String {
    let config = claude_config(servers);
    if !cfg!(windows) {
        return config;
    }
    config_file(&crate::agent::bca_home().join("mcp"), &config).unwrap_or(config)
}

/// `config` written once to `dir/claude-<hash>.json`; its path with forward slashes, which every Windows shell takes.
fn config_file(dir: &Path, config: &str) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    config.hash(&mut hasher);
    let path = dir.join(format!("claude-{:016x}.json", hasher.finish()));
    if std::fs::read_to_string(&path).ok().as_deref() != Some(config) {
        std::fs::create_dir_all(dir).ok()?;
        std::fs::write(&path, config).ok()?;
    }
    Some(path.to_string_lossy().replace('\\', "/"))
}

/// Codex's `-c` overrides (TOML), one per server, for this run only.
pub fn codex_overrides(servers: &Servers) -> Vec<String> {
    use crate::launch::toml_basic;
    let table = |m: &BTreeMap<String, String>| {
        let pairs: Vec<String> = m.iter().map(|(k, v)| format!("{}={}", toml_basic(k), toml_basic(v))).collect();
        format!("{{{}}}", pairs.join(","))
    };
    servers
        .0
        .iter()
        .map(|server| {
            let name = &server.name;
            match &server.transport {
                // As project memory always gave it, so Codex sees the same text as before.
                Transport::Http { url, headers } if headers.is_empty() => format!("mcp_servers.{name}.url={}", Value::String(url.clone())),
                Transport::Http { url, headers } => format!("mcp_servers.{name}={{url={},http_headers={}}}", toml_basic(url), table(headers)),
                Transport::Stdio { command, args, env } => {
                    let args: Vec<String> = args.iter().map(|a| toml_basic(a)).collect();
                    let mut value = format!("mcp_servers.{name}={{command={},args=[{}]", toml_basic(command), args.join(","));
                    if !env.is_empty() {
                        value.push_str(&format!(",env={}", table(env)));
                    }
                    value.push('}');
                    value
                }
            }
        })
        .collect()
}

/// The `mcp` entry merged into opencode's `OPENCODE_CONFIG_CONTENT`.
pub fn opencode_mcp(servers: &Servers) -> Value {
    let mut all = Map::new();
    for server in &servers.0 {
        let entry = match &server.transport {
            Transport::Http { url, headers } if headers.is_empty() => json!({ "type": "remote", "url": url, "enabled": true }),
            Transport::Http { url, headers } => json!({ "type": "remote", "url": url, "headers": headers, "enabled": true }),
            Transport::Stdio { command, args, env } => {
                let mut line = vec![command.clone()];
                line.extend(args.iter().cloned());
                if env.is_empty() {
                    json!({ "type": "local", "command": line, "enabled": true })
                } else {
                    json!({ "type": "local", "command": line, "environment": env, "enabled": true })
                }
            }
        };
        all.insert(server.name.clone(), entry);
    }
    Value::Object(all)
}

// ---- BC Agents' own servers (<home>/mcp.json) -------------------------------------------------------------------

/// A server the user added to BC Agents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Managed {
    pub name: String,
    #[serde(flatten)]
    pub transport: Transport,
    /// Every project gets it, except those in `off_in`.
    #[serde(default)]
    pub all_projects: bool,
    /// With `all_projects` off: the projects that get it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// With `all_projects` on: the projects where it is turned off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off_in: Vec<String>,
    /// What it does, in a sentence or two (filled when it was added from its repository, `mcp_import`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// The repository it was added from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Managed {
    /// Whether an agent working in `dir` (whose repository's main checkout is `root`) gets it.
    pub fn enabled_for(&self, root: &Path, dir: &Path) -> bool {
        let matches = |p: &String| in_project(Path::new(p), root, dir);
        if self.all_projects { !self.off_in.iter().any(matches) } else { self.projects.iter().any(matches) }
    }

    /// Turns it on or off for one project, keeping the rest as they are.
    pub fn set_enabled(&mut self, project: &str, on: bool) {
        let (list, add) = if self.all_projects { (&mut self.off_in, !on) } else { (&mut self.projects, on) };
        list.retain(|p| p != project);
        if add {
            list.push(project.to_string());
        }
    }

    /// Every project, or none, keeping no per-project exceptions.
    pub fn set_all(&mut self, on: bool) {
        self.all_projects = on;
        self.projects.clear();
        self.off_in.clear();
    }

    pub fn server(&self) -> Server {
        Server { name: self.name.clone(), transport: self.transport.clone() }
    }
}

/// Whether `project` (a folder the user chose) covers an agent in `dir` of the repository whose main checkout is
/// `root`: `dir` or `root` is that folder or inside it (a worktree lives outside the checkout, so `root` counts).
pub fn in_project(project: &Path, root: &Path, dir: &Path) -> bool {
    dir.starts_with(project) || root.starts_with(project)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    #[serde(default)]
    pub servers: Vec<Managed>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join("mcp.json")
}

/// The user's servers; none when the file is missing.
///
/// # Errors
/// When it cannot be read or parsed.
pub fn load(home: &Path) -> Result<File, String> {
    match std::fs::read_to_string(path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not valid: {e}", path(home).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(format!("Cannot read {}: {e}", path(home).display())),
    }
}

/// Saves the servers, readable by the owner only (a header may hold a key written out).
///
/// # Errors
/// When the file cannot be written.
pub fn save(home: &Path, file: &File) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| format!("Cannot create {}: {e}", home.display()))?;
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic_private(&path(home), &text)
}

/// A server name every agent takes as a key: letters, digits, `-` and `_`.
///
/// # Errors
/// When it is empty or has another character, or is the memory server's.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("{name:?} is not a server name: use letters, digits, - and _"));
    }
    if name == crate::hindsight::SERVER_NAME {
        return Err(format!("{name} is project memory's server; pick another name"));
    }
    Ok(())
}

/// Checks a server before it is saved: its name, an http(s) address or a command, env names.
///
/// # Errors
/// What is wrong, for the user.
pub fn check(server: &Managed) -> Result<(), String> {
    check_name(&server.name)?;
    match &server.transport {
        Transport::Stdio { command, env, .. } => {
            if command.trim().is_empty() {
                return Err("The command is empty".into());
            }
            if let Some(bad) = env.keys().find(|k| k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
                return Err(format!("{bad:?} is not an environment variable name"));
            }
        }
        Transport::Http { url, headers } => {
            if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains(char::is_whitespace) {
                return Err(format!("The address must start with http:// or https://: {url}"));
            }
            if let Some(bad) = headers.keys().find(|k| k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
                return Err(format!("{bad:?} is not a header name"));
            }
        }
    }
    Ok(())
}

/// Adds `server`, or replaces the one of its name.
///
/// # Errors
/// When it does not pass [`check`] or the file cannot be read or written.
pub fn upsert(home: &Path, server: Managed) -> Result<(), String> {
    check(&server)?;
    let mut file = load(home)?;
    match file.servers.iter_mut().find(|s| s.name == server.name) {
        Some(old) => *old = server,
        None => file.servers.push(server),
    }
    save(home, &file)
}

/// Removes the server `name`.
///
/// # Errors
/// When there is none, or the file cannot be read or written.
pub fn remove(home: &Path, name: &str) -> Result<(), String> {
    let mut file = load(home)?;
    let before = file.servers.len();
    file.servers.retain(|s| s.name != name);
    if file.servers.len() == before {
        return Err(format!("No MCP server named {name}"));
    }
    save(home, &file)
}

/// Changes the server `name` with `change` and saves it.
///
/// # Errors
/// When there is none, or the file cannot be read or written.
pub fn update(home: &Path, name: &str, change: impl FnOnce(&mut Managed)) -> Result<(), String> {
    let mut file = load(home)?;
    change(file.servers.iter_mut().find(|s| s.name == name).ok_or_else(|| format!("No MCP server named {name}"))?);
    save(home, &file)
}

/// The servers an agent starting in `cwd` gets; `None` when there are none. Starts the built-in memory server first
/// when memory needs it (`hindsight::for_dir`).
pub fn for_dir(cwd: &str) -> Option<Servers> {
    let memory = crate::hindsight::for_dir(cwd);
    let servers = for_dir_in(&crate::agent::bca_home(), cwd, memory.as_ref(), &|name| std::env::var(name).ok());
    (!servers.0.is_empty()).then_some(servers)
}

/// Exactly the servers `names` of BC Agents' list, with memory: the bank `bank` when given (a custom bot's own),
/// else the project's. `None` when that is nothing. For a launch an automation or a custom bot chose
/// (`app_session::Overrides`).
pub fn chosen(cwd: &str, names: &[String], bank: Option<&str>) -> Option<Servers> {
    let memory = match bank {
        Some(bank) => crate::hindsight::for_bank(bank),
        None => crate::hindsight::for_dir(cwd),
    };
    let servers = chosen_in(&crate::agent::bca_home(), names, memory.as_ref(), &|name| std::env::var(name).ok());
    (!servers.0.is_empty()).then_some(servers)
}

/// [`chosen`] for `home`, with the memory already found and `${VAR}` read through `lookup`. A name that is not in
/// the list, or whose variable is not set, is left out and reported on stderr.
pub fn chosen_in(home: &Path, names: &[String], memory: Option<&crate::hindsight::Memory>, lookup: &dyn Fn(&str) -> Option<String>) -> Servers {
    let mut servers = Servers::default();
    if let Some(memory) = memory {
        servers.push(crate::hindsight::server(memory));
    }
    let file = load(home).unwrap_or_default();
    for name in names {
        let Some(managed) = file.servers.iter().find(|m| &m.name == name) else {
            eprintln!("bca: MCP server {name} left out: it is not in BC Agents' list");
            continue;
        };
        match managed.transport.expanded_with(lookup) {
            Ok(transport) => servers.push(Server { name: managed.name.clone(), transport }),
            Err(e) => eprintln!("bca: MCP server {name} left out: {e}"),
        }
    }
    servers
}

/// [`for_dir`] for `home`, with the project's memory already found and `${VAR}` read through `lookup`. A server
/// whose variable is not set is left out, and its name (never a value) reported on stderr.
pub fn for_dir_in(home: &Path, cwd: &str, memory: Option<&crate::hindsight::Memory>, lookup: &dyn Fn(&str) -> Option<String>) -> Servers {
    let mut servers = Servers::default();
    if let Some(memory) = memory {
        servers.push(crate::hindsight::server(memory));
    }
    let file = load(home).unwrap_or_else(|e| {
        eprintln!("bca: {e}");
        File::default()
    });
    let dir = Path::new(cwd);
    let root = crate::hindsight::project_root(dir);
    let wanted = crate::tasksource::servers_for(home, &root, dir);
    for managed in file.servers.iter().filter(|m| m.enabled_for(&root, dir) || wanted.contains(&m.name)) {
        match managed.transport.expanded_with(lookup) {
            Ok(transport) => servers.push(Server { name: managed.name.clone(), transport }),
            Err(e) => eprintln!("bca: MCP server {} left out: {e}", managed.name),
        }
    }
    servers
}

// ---- What each agent CLI has configured itself (read-only) ------------------------------------------------------

/// A server an agent CLI has configured on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Configured {
    pub name: String,
    /// `Claude Code` or `Codex`.
    pub agent: &'static str,
    /// Where it is set: the file and, for Claude, its scope.
    pub source: String,
    /// Its command line or address.
    pub summary: String,
}

/// Claude Code's own settings file: `$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`.
pub fn claude_json() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(".claude.json"),
        None => crate::platform::home_dir().join(".claude.json"),
    }
}

/// Records `dir` as trusted in Claude Code's `.claude.json` (`projects[dir].hasTrustDialogAccepted`), as answering
/// Yes to its "Do you trust the files in this folder?" does, so a conversation BC Agents starts (a Lead, its workers,
/// an automation) begins working instead of waiting at that question. Nothing changes when Claude Code has no
/// `.claude.json` yet or already trusts the folder.
pub fn trust_claude_folder(dir: &str) -> Result<(), String> {
    trust_claude_folder_in(&claude_json(), dir)
}

fn trust_claude_folder_in(file: &Path, dir: &str) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(file) else { return Ok(()) };
    let mut config: Value = serde_json::from_str(&text).map_err(|e| format!("{} is not readable: {e}", file.display()))?;
    // Claude Code's keys are the folder with forward slashes (`C:/Users/me/x` on Windows).
    let key = dir.replace('\\', "/");
    let Some(root) = config.as_object_mut() else { return Ok(()) };
    let projects = root.entry("projects").or_insert_with(|| json!({}));
    let Some(projects) = projects.as_object_mut() else { return Ok(()) };
    let entry = projects.entry(key).or_insert_with(|| json!({}));
    let Some(entry) = entry.as_object_mut() else { return Ok(()) };
    if entry.get("hasTrustDialogAccepted") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    entry.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(file, &text)
}

/// Codex's configuration: `$CODEX_HOME/config.toml`, else `~/.codex/config.toml`.
pub fn codex_toml() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::platform::home_dir().join(".codex"))
        .join("config.toml")
}

/// What Claude Code and Codex have configured, for `project` (its `.mcp.json` and Claude's servers of that folder)
/// or, without one, Claude's servers of every project. Unreadable files add nothing.
pub fn configured(project: Option<&Path>) -> Vec<Configured> {
    configured_in(&claude_json(), &codex_toml(), project)
}

pub fn configured_in(claude: &Path, codex: &Path, project: Option<&Path>) -> Vec<Configured> {
    let mut out = Vec::new();
    let read_json = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    if let Some(config) = read_json(claude) {
        let shown = claude.display().to_string();
        push_claude(&mut out, &config["mcpServers"], &format!("{shown} (user)"));
        if let Some(projects) = config["projects"].as_object() {
            for (folder, settings) in projects {
                if project.is_none_or(|p| Path::new(folder) == p) {
                    push_claude(&mut out, &settings["mcpServers"], &format!("{shown} (project {folder})"));
                }
            }
        }
    }
    if let Some(file) = project.map(|p| p.join(".mcp.json"))
        && let Some(config) = read_json(&file)
    {
        push_claude(&mut out, &config["mcpServers"], &file.display().to_string());
    }
    if let Some(config) = std::fs::read_to_string(codex).ok().and_then(|t| t.parse::<toml::Table>().ok())
        && let Some(servers) = config.get("mcp_servers").and_then(|s| s.as_table())
    {
        for (name, server) in servers {
            let text = |k: &str| server.get(k).and_then(|v| v.as_str()).map(str::to_string);
            let summary = match (text("url"), text("command")) {
                (Some(url), _) => url,
                (None, Some(command)) => {
                    let args = server.get("args").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|a| a.as_str());
                    std::iter::once(command.as_str()).chain(args).collect::<Vec<_>>().join(" ")
                }
                (None, None) => String::new(),
            };
            out.push(Configured { name: name.clone(), agent: "Codex", source: codex.display().to_string(), summary });
        }
    }
    out
}

fn push_claude(out: &mut Vec<Configured>, servers: &Value, source: &str) {
    let Some(servers) = servers.as_object() else { return };
    for (name, server) in servers {
        let summary = match (server["url"].as_str(), server["command"].as_str()) {
            (Some(url), _) => url.to_string(),
            (None, Some(command)) => {
                let args = server["args"].as_array().into_iter().flatten().filter_map(Value::as_str);
                std::iter::once(command).chain(args).collect::<Vec<_>>().join(" ")
            }
            (None, None) => String::new(),
        };
        out.push(Configured { name: name.clone(), agent: "Claude Code", source: source.to_string(), summary });
    }
}

// ---- bca mcp ----------------------------------------------------------------------------------------------------

pub const USAGE: &str = "usage: bca mcp <command>
  list [--project DIR] [--json]
                 BC Agents' servers (where each is on) and, read-only, those Claude Code and Codex have configured
  add <name> [--all | --project DIR] [--env K=V]... -- <command> [args...]
  add <name> [--all | --project DIR] [--header 'K: V']... <url>
                 add (or replace) a stdio or streamable HTTP server; values may say ${VAR} from your environment
  add-url <github/gitlab url> [--yes] [--all | --project DIR] [--env K=V]... [--name N] [--no-agent]
                 read the repository and work out its server (server.json, README, package.json, pyproject.toml);
                 when that is only a guess, your agent CLI reads it too (not with --no-agent). Shows what it found;
                 --yes adds it
  remove <name>
  enable <name> [--all | --project DIR]
  disable <name> [--all | --project DIR]
                 turn it on or off for one project (default: the current folder's) or every project
  test <name> [--json]
                 start it, ask for its tools, stop it";

fn current_dir() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|e| format!("Cannot get the current directory: {e}"))
}

/// The project a `--project DIR` (else the current folder) names: its repository's main checkout, else the folder.
fn project_arg(dir: Option<&String>) -> Result<String, String> {
    let dir = match dir {
        Some(d) => PathBuf::from(d),
        None => current_dir()?,
    };
    let dir = crate::platform::canonicalize(&dir).map_err(|e| format!("{} is not usable: {e}", dir.display()))?;
    Ok(crate::hindsight::project_root(&dir).to_string_lossy().into_owned())
}

/// `K=V` (env) or `K: V` (header).
fn pair(text: &str, sep: char) -> Result<(String, String), String> {
    let (k, v) = text.split_once(sep).ok_or_else(|| format!("{text:?} is not NAME{sep}VALUE"))?;
    Ok((k.trim().to_string(), v.trim_start().to_string()))
}

pub fn run(args: &[String]) -> Result<(), String> {
    let home = crate::agent::bca_home();
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    let value_of = |flag: &str| rest.windows(2).find(|w| w[0] == flag).map(|w| &w[1]);
    let flag = |f: &str| rest.iter().any(|a| a == f);
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "list" | "ls" => {
            let project = match value_of("--project") {
                Some(_) => project_arg(value_of("--project"))?,
                None => project_arg(None).unwrap_or_default(),
            };
            let file = load(&home)?;
            let root = PathBuf::from(&project);
            let agents = configured(Some(&root));
            if flag("--json") {
                let managed: Vec<Value> = file
                    .servers
                    .iter()
                    .map(|m| json!({ "name": m.name, "summary": m.transport.summary(), "all_projects": m.all_projects, "projects": m.projects, "off_in": m.off_in, "here": m.enabled_for(&root, &root) }))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&json!({ "project": project, "managed": managed, "configured": agents })).map_err(|e| e.to_string())?);
                return Ok(());
            }
            println!("BC Agents' servers ({}):", path(&home).display());
            if file.servers.is_empty() {
                println!("  none (bca mcp add)");
            }
            for m in &file.servers {
                let scope = if m.all_projects {
                    if m.off_in.is_empty() { "every project".to_string() } else { format!("every project except {}", m.off_in.join(", ")) }
                } else if m.projects.is_empty() {
                    "no project".to_string()
                } else {
                    m.projects.join(", ")
                };
                let here = if m.enabled_for(&root, &root) { "on here" } else { "off here" };
                println!("  {}  {}\n      {scope}; {here}", m.name, m.transport.summary());
            }
            println!("\nConfigured by the agents themselves (read-only):");
            if agents.is_empty() {
                println!("  none");
            }
            for c in &agents {
                println!("  {}  {}  [{}: {}]", c.name, c.summary, c.agent, c.source);
            }
            Ok(())
        }
        "add" => {
            let name = rest.first().filter(|n| !n.starts_with('-')).ok_or(USAGE)?.clone();
            let (opts, command): (&[String], Option<&[String]>) = match rest.iter().position(|a| a == "--") {
                Some(at) => (&rest[1..at], Some(&rest[at + 1..])),
                None => (&rest[1..], None),
            };
            let mut env = BTreeMap::new();
            let mut headers = BTreeMap::new();
            let (mut all, mut project, mut url) = (false, None, None);
            let mut it = opts.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--all" => all = true,
                    "--project" => project = Some(it.next().ok_or("--project needs a folder")?.clone()),
                    "--env" => {
                        let (k, v) = pair(it.next().ok_or("--env needs NAME=VALUE")?, '=')?;
                        env.insert(k, v);
                    }
                    "--header" => {
                        let (k, v) = pair(it.next().ok_or("--header needs 'Name: value'")?, ':')?;
                        headers.insert(k, v);
                    }
                    other if other.starts_with('-') => return Err(format!("bca mcp add does not take {other}\n{USAGE}")),
                    other if url.is_none() => url = Some(other.to_string()),
                    other => return Err(format!("Extra argument {other:?}\n{USAGE}")),
                }
            }
            if !headers.is_empty() && command.is_some() {
                return Err("--header is for an http(s) server".into());
            }
            let transport = match (command, url) {
                (Some([program, args @ ..]), None) => Transport::Stdio { command: program.clone(), args: args.to_vec(), env },
                (None, Some(url)) if env.is_empty() => Transport::Http { url, headers },
                _ => return Err(format!("Give either -- <command> [args...] or an http(s) address\n{USAGE}")),
            };
            let mut server = Managed { name: name.clone(), transport, all_projects: all, projects: Vec::new(), off_in: Vec::new(), summary: String::new(), source: None };
            if !all {
                server.projects.push(project_arg(project.as_ref())?);
            }
            upsert(&home, server)?;
            println!("Added {name}. Agents started or resumed from now on get it.");
            Ok(())
        }
        "add-url" => {
            let url = rest.first().filter(|u| !u.starts_with('-')).ok_or(USAGE)?;
            let mut detected = if flag("--no-agent") { crate::mcp_import::detect(url)? } else { crate::mcp_import::detect_any(url)? };
            if let Some(name) = value_of("--name") {
                detected.name = name.clone();
            }
            let mut values = BTreeMap::new();
            for w in rest.windows(2).filter(|w| w[0] == "--env") {
                let (k, v) = pair(&w[1], '=')?;
                values.insert(k, v);
            }
            if flag("--json") && !flag("--yes") {
                println!("{}", serde_json::to_string_pretty(&detected).map_err(|e| e.to_string())?);
                return Ok(());
            }
            println!("{}  {}", detected.name, detected.transport.summary());
            if !detected.summary.is_empty() {
                println!("  {}", detected.summary);
            }
            println!("  from {} ({:?} confidence), {}", detected.source, detected.confidence, detected.repo);
            for need in &detected.needs {
                let given = if values.get(&need.name).is_some_and(|v| !v.is_empty()) { "given" } else { "from the environment" };
                println!("  needs {}{}: {given}{}", need.name, if need.required { " (required)" } else { "" }, if need.description.is_empty() { String::new() } else { format!(" — {}", need.description) });
            }
            if !flag("--yes") {
                println!("
Nothing saved. Add it with: bca mcp add-url {url} --yes [--all | --project DIR] [--env NAME=value]");
                return Ok(());
            }
            let all = flag("--all");
            let mut server = crate::mcp_import::managed(&detected, &values, all);
            if !all {
                server.projects.push(project_arg(value_of("--project"))?);
            }
            upsert(&home, server)?;
            println!("Added {}. Agents started or resumed from now on get it.", detected.name);
            Ok(())
        }
        "remove" | "rm" => {
            let name = rest.first().ok_or(USAGE)?;
            remove(&home, name)?;
            println!("Removed {name}.");
            Ok(())
        }
        "enable" | "disable" => {
            let name = rest.first().ok_or(USAGE)?;
            let on = cmd == "enable";
            if flag("--all") {
                update(&home, name, |m| m.set_all(on))?;
                println!("{name} is {} for every project.", if on { "on" } else { "off" });
            } else {
                let project = project_arg(value_of("--project"))?;
                update(&home, name, |m| m.set_enabled(&project, on))?;
                println!("{name} is {} in {project}.", if on { "on" } else { "off" });
            }
            Ok(())
        }
        "test" => {
            let name = rest.first().ok_or(USAGE)?;
            let file = load(&home)?;
            let server = file.servers.iter().find(|s| &s.name == name).ok_or_else(|| format!("No MCP server named {name}"))?;
            let report = crate::mcp_client::test(&server.transport.expanded()?)?;
            if flag("--json") {
                println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
            } else {
                println!("{name} started ({}); {} tool(s):", report.server, report.tools.len());
                for tool in &report.tools {
                    println!("  {}  {}", tool.name, tool.description.lines().next().unwrap_or_default());
                }
            }
            Ok(())
        }
        other => Err(format!("Unknown command bca mcp {other}\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_trusted_in_claude_json_keeping_everything_else() {
        let dir = std::env::temp_dir().join(format!("bca-trust-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".claude.json");
        trust_claude_folder_in(&file, r"C:\x").unwrap();
        assert!(!file.exists(), "no .claude.json: nothing is made");
        std::fs::write(&file, r#"{"numStartups":3,"projects":{"C:/y":{"allowedTools":["a"]}}}"#).unwrap();
        trust_claude_folder_in(&file, r"C:\x").unwrap();
        trust_claude_folder_in(&file, "C:/y").unwrap();
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(got["numStartups"], 3);
        assert_eq!(got["projects"]["C:/x"]["hasTrustDialogAccepted"], true);
        assert_eq!(got["projects"]["C:/y"], json!({"allowedTools": ["a"], "hasTrustDialogAccepted": true}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_file_is_written_once_and_named_by_contents() {
        let dir = std::env::temp_dir().join(format!("bca-mcp-test-{}", std::process::id()));
        let config = r#"{"mcpServers":{"hindsight":{"type":"http","url":"http://127.0.0.1:1/mcp/b/"}}}"#;
        let path = config_file(&dir, config).unwrap();
        assert!(!path.contains('\\') && path.ends_with(".json"), "{path}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), config);
        assert_eq!(config_file(&dir, config).unwrap(), path);
        assert_ne!(config_file(&dir, "{}").unwrap(), path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn stdio(name: &str) -> Server {
        let env = BTreeMap::from([("TOKEN".to_string(), "s3cret".to_string())]);
        Server { name: name.into(), transport: Transport::Stdio { command: "npx".into(), args: vec!["-y".into(), "pkg".into()], env } }
    }

    fn http(name: &str, headers: &[(&str, &str)]) -> Server {
        let headers = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Server { name: name.into(), transport: Transport::Http { url: "https://h.example/mcp".into(), headers } }
    }

    #[test]
    fn variables_are_replaced_and_a_missing_one_is_named() {
        let lookup = |n: &str| (n == "KEY").then(|| "v".to_string());
        assert_eq!(expand("Bearer ${KEY}!", &lookup).unwrap(), "Bearer v!");
        assert_eq!(expand("$5 and ${open", &lookup).unwrap(), "$5 and ${open");
        assert_eq!(expand("${NOPE}", &lookup).unwrap_err(), "The environment variable NOPE is not set");
    }

    #[test]
    fn each_agent_gets_every_server_its_own_way() {
        let servers = Servers(vec![stdio("tracker"), http("docs", &[("Authorization", "Bearer x")]), http("plain", &[])]);
        let claude: Value = serde_json::from_str(&claude_config(&servers)).unwrap();
        assert_eq!(claude["mcpServers"]["tracker"], json!({"type": "stdio", "command": "npx", "args": ["-y", "pkg"], "env": {"TOKEN": "s3cret"}}));
        assert_eq!(claude["mcpServers"]["docs"], json!({"type": "http", "url": "https://h.example/mcp", "headers": {"Authorization": "Bearer x"}}));
        let codex = codex_overrides(&servers);
        assert_eq!(codex[0], r#"mcp_servers.tracker={command="npx",args=["-y","pkg"],env={"TOKEN"="s3cret"}}"#);
        assert_eq!(codex[1], r#"mcp_servers.docs={url="https://h.example/mcp",http_headers={"Authorization"="Bearer x"}}"#);
        assert_eq!(codex[2], r#"mcp_servers.plain.url="https://h.example/mcp""#);
        // Each override parses as TOML.
        for o in &codex {
            let (key, value) = o.split_once('=').unwrap();
            assert!(format!("{} = {value}", key.replace("mcp_servers.", "")).parse::<toml::Table>().is_ok(), "{o}");
        }
        let opencode = opencode_mcp(&servers);
        assert_eq!(opencode["tracker"], json!({"type": "local", "command": ["npx", "-y", "pkg"], "environment": {"TOKEN": "s3cret"}, "enabled": true}));
        assert_eq!(opencode["plain"], json!({"type": "remote", "url": "https://h.example/mcp", "enabled": true}));
    }

    #[test]
    fn a_server_is_on_where_the_user_turned_it_on() {
        let mut m = Managed { name: "t".into(), transport: http("t", &[]).transport, all_projects: false, projects: vec![], off_in: vec![], summary: String::new(), source: None };
        let (root, wt) = (Path::new("/src/app"), Path::new("/src/app-wt/fix-claude"));
        assert!(!m.enabled_for(root, wt));
        m.set_enabled("/src/app", true);
        assert!(m.enabled_for(root, wt) && m.enabled_for(root, Path::new("/src/app/sub")));
        assert!(!m.enabled_for(Path::new("/src/other"), Path::new("/src/other")));
        m.set_all(true);
        m.set_enabled("/src/app", false);
        assert_eq!(m.off_in, ["/src/app"]);
        assert!(!m.enabled_for(root, wt) && m.enabled_for(Path::new("/src/other"), Path::new("/src/other")));
        m.set_enabled("/src/app", true);
        assert!(m.off_in.is_empty());
    }

    #[test]
    fn names_and_addresses_are_checked() {
        let base = Managed { name: "ok_1-a".into(), transport: http("x", &[]).transport, all_projects: true, projects: vec![], off_in: vec![], summary: String::new(), source: None };
        assert!(check(&base).is_ok());
        assert!(check(&Managed { name: "a b".into(), ..base.clone() }).is_err());
        assert!(check(&Managed { name: "hindsight".into(), ..base.clone() }).is_err());
        let ftp = Managed { transport: Transport::Http { url: "ftp://x".into(), headers: BTreeMap::new() }, ..base.clone() };
        assert!(check(&ftp).is_err());
        let env = BTreeMap::from([("BAD-NAME".to_string(), "v".to_string())]);
        assert!(check(&Managed { transport: Transport::Stdio { command: "x".into(), args: vec![], env }, ..base }).is_err());
    }

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-mcp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn launch_servers_are_memory_then_the_users_with_variables_filled_in() {
        let home = temp_home("launch");
        let project = home.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let project = crate::platform::canonicalize(&project).unwrap();
        let mut keyed = Managed { name: "keyed".into(), transport: http("k", &[("Authorization", "Bearer ${MCP_TEST_KEY}")]).transport, all_projects: true, projects: vec![], off_in: vec![], summary: String::new(), source: None };
        upsert(&home, keyed.clone()).unwrap();
        keyed.name = "missing".into();
        keyed.transport = http("m", &[("X", "${NOT_SET_ANYWHERE}")]).transport;
        upsert(&home, keyed).unwrap();
        let elsewhere = Managed { name: "elsewhere".into(), transport: stdio("e").transport, all_projects: false, projects: vec!["/nowhere".into()], off_in: vec![], summary: String::new(), source: None };
        upsert(&home, elsewhere).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(path(&home)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let memory = crate::hindsight::Memory { bank: "b".into(), endpoint: "http://127.0.0.1:1/mcp/b/".into() };
        let lookup = |n: &str| (n == "MCP_TEST_KEY").then(|| "k1".to_string());
        let got = for_dir_in(&home, &project.to_string_lossy(), Some(&memory), &lookup);
        let names: Vec<&str> = got.0.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["hindsight", "keyed"]);
        assert_eq!(got.0[1].transport, Transport::Http { url: "https://h.example/mcp".into(), headers: BTreeMap::from([("Authorization".into(), "Bearer k1".into())]) });
        remove(&home, "keyed").unwrap();
        assert!(remove(&home, "keyed").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn agent_configured_servers_are_listed_with_their_source() {
        let dir = temp_home("configured");
        let claude = dir.join(".claude.json");
        let project = dir.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(&claude, json!({
            "mcpServers": {"github": {"type": "http", "url": "https://api.githubcopilot.com/mcp/"}},
            "projects": {project.to_string_lossy(): {"mcpServers": {"db": {"command": "pg-mcp", "args": ["--ro"]}}}, "/other": {"mcpServers": {"x": {"command": "x"}}}}
        }).to_string()).unwrap();
        std::fs::write(project.join(".mcp.json"), r#"{"mcpServers":{"local":{"command":"node","args":["s.js"]}}}"#).unwrap();
        let codex = dir.join("config.toml");
        std::fs::write(&codex, "model = \"x\"\n[mcp_servers.docs]\ncommand = \"docs-mcp\"\nargs = [\"serve\"]\n[mcp_servers.remote]\nurl = \"https://r.example/mcp\"\n").unwrap();
        let before = std::fs::read(&claude).unwrap();
        let got = configured_in(&claude, &codex, Some(&project));
        let rows: Vec<(&str, &str, &str)> = got.iter().map(|c| (c.name.as_str(), c.agent, c.summary.as_str())).collect();
        assert_eq!(rows, [
            ("github", "Claude Code", "https://api.githubcopilot.com/mcp/"),
            ("db", "Claude Code", "pg-mcp --ro"),
            ("local", "Claude Code", "node s.js"),
            ("docs", "Codex", "docs-mcp serve"),
            ("remote", "Codex", "https://r.example/mcp"),
        ]);
        assert!(got[1].source.ends_with(&format!("(project {})", project.display())));
        assert_eq!(configured_in(&claude, &codex, None).len(), 5, "every project's, no .mcp.json");
        assert_eq!(std::fs::read(&claude).unwrap(), before);
        assert!(configured_in(&dir.join("none"), &dir.join("none.toml"), None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listed_summaries_never_show_values() {
        assert_eq!(stdio("t").transport.summary(), "npx -y pkg  (env: TOKEN)");
        assert_eq!(http("d", &[("Authorization", "Bearer x")]).transport.summary(), "https://h.example/mcp  (headers: Authorization)");
    }
}
