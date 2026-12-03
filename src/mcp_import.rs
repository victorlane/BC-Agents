//! Adding an MCP server from its repository's address (`bca mcp add-url`, the MCP page's "Add from URL").
//!
//! [`detect`] reads a few files of a GitHub or GitLab repository over HTTPS, nothing else, and derives the server
//! from the most reliable one it finds, best first:
//! 1. `server.json` (the MCP registry's format): its packages (npm, PyPI, OCI with their runtime arguments and
//!    environment variables) or its remotes;
//! 2. a `"mcpServers"` JSON block in the README, used as it is;
//! 3. a `claude mcp add …` line in the README;
//! 4. `package.json` with a `bin` (`npx -y <name>`), or `pyproject.toml` with a script (`uvx …`, from PyPI when the
//!    package is published there, else from the repository).
//!
//! When nothing fits, or only a guess does, [`detect_any`] asks the user's agent CLI (Claude Code, else Codex) to read
//! the same files and answer with one server as JSON, which is checked like a server typed in by hand. Nothing is run
//! from the repository either way: what is detected is shown, and saved only when the user adds it ([`add`]).

use crate::mcp::{self, Managed, Transport};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// Where the repository lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Host {
    GitHub,
    GitLab,
}

/// A repository named by an address, with the branch and folder the address points into, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub host: Host,
    /// `owner/repo` (GitLab: `group/sub/repo`).
    pub path: String,
    pub branch: Option<String>,
    /// A folder inside the repository (a monorepo's server), without slashes at either end; empty for the root.
    pub dir: String,
}

impl Repo {
    pub fn web_url(&self) -> String {
        match self.host {
            Host::GitHub => format!("https://github.com/{}", self.path),
            Host::GitLab => format!("https://gitlab.com/{}", self.path),
        }
    }

    /// The repository's last path segment (`flywizz`).
    pub fn name(&self) -> &str {
        let base = if self.dir.is_empty() { &self.path } else { &self.dir };
        base.rsplit('/').next().unwrap_or(base)
    }
}

/// How sure the detection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// A guess from the files (a CLI that may or may not be the server): the agent is asked to check.
    Low,
    Medium,
    /// The repository says how to run its server (`server.json`, an `mcpServers` block, a remote address).
    High,
}

/// A server found for a repository, for the user to confirm.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Detected {
    pub name: String,
    pub transport: Transport,
    /// One or two sentences on what it does (at most [`SUMMARY_MAX`] characters).
    pub summary: String,
    /// Environment variables (or headers) it needs a value for, `${NAME}` in the transport until the user gives one.
    pub needs: Vec<Need>,
    /// Which file or method it came from (`server.json`, `README mcpServers`, `agent`, …).
    pub source: String,
    pub confidence: Confidence,
    pub repo: String,
}

/// A value the server needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
}

pub const SUMMARY_MAX: usize = 200;

// ---- Addresses --------------------------------------------------------------------------------------------------

/// Reads a GitHub or GitLab address: `https://github.com/o/r`, `github.com/o/r.git`, `git@github.com:o/r.git`,
/// `…/tree/<branch>/<dir>` (GitLab `…/-/tree/<branch>/<dir>`).
///
/// # Errors
/// When it is not a GitHub or GitLab repository address.
pub fn parse_url(url: &str) -> Result<Repo, String> {
    let text = url.trim().trim_end_matches('/');
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .or_else(|| text.strip_prefix("git@").map(|r| r.trim_start()))
        .unwrap_or(text);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let (host, rest) = if let Some(r) = rest.strip_prefix("github.com").and_then(|r| r.strip_prefix(['/', ':'])) {
        (Host::GitHub, r)
    } else if let Some(r) = rest.strip_prefix("gitlab.com").and_then(|r| r.strip_prefix(['/', ':'])) {
        (Host::GitLab, r)
    } else {
        return Err(format!("{url} is not a GitHub or GitLab repository address"));
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (repo_part, tree) = match host {
        Host::GitHub => match rest.split_once("/tree/").or_else(|| rest.split_once("/blob/")) {
            Some((r, t)) => (r, Some(t)),
            None => (rest, None),
        },
        Host::GitLab => match rest.split_once("/-/tree/").or_else(|| rest.split_once("/-/blob/")) {
            Some((r, t)) => (r, Some(t)),
            None => (rest.split("/-/").next().unwrap_or(rest), None),
        },
    };
    let path = repo_part.trim_end_matches(".git").trim_matches('/').to_string();
    let segments = path.split('/').filter(|s| !s.is_empty()).count();
    let enough = match host {
        Host::GitHub => segments == 2,
        Host::GitLab => segments >= 2,
    };
    let clean = path.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
    if !enough || !clean {
        return Err(format!("{url} does not name a repository (expected …/owner/repo)"));
    }
    let (branch, dir) = match tree {
        Some(t) => {
            let (b, d) = t.split_once('/').unwrap_or((t, ""));
            (Some(b.to_string()), d.trim_matches('/').to_string())
        }
        None => (None, String::new()),
    };
    Ok(Repo { host, path, branch, dir })
}

// ---- Fetching ---------------------------------------------------------------------------------------------------

/// What was read of a repository: its description and the files found, by path relative to [`Repo::dir`].
#[derive(Clone, Debug, Default)]
pub struct Files {
    pub description: Option<String>,
    pub branch: String,
    pub files: BTreeMap<String, String>,
}

/// The files looked for, in the server's folder.
const WANTED: [&str; 12] = [
    "server.json",
    "README.md",
    "package.json",
    "pyproject.toml",
    ".mcp.json",
    "mcp.json",
    "smithery.yaml",
    "Cargo.toml",
    "go.mod",
    "Dockerfile",
    "readme.md",
    "README.rst",
];

/// A file is kept up to this size.
const FILE_MAX: usize = 256 * 1024;

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .user_agent(concat!("bc-agents/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// GET `url` as text; `None` for anything but 200.
fn get(agent: &ureq::Agent, url: &str) -> Option<String> {
    let mut response = agent.get(url).call().ok()?;
    if response.status() != 200 {
        return None;
    }
    let text = response.body_mut().with_config().limit(FILE_MAX as u64).read_to_string().ok()?;
    Some(text)
}

fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Reads the repository's description and the [`WANTED`] files of its server's folder (blocking, a few seconds).
///
/// # Errors
/// When the repository cannot be found (private, misspelled) or the host cannot be reached.
pub fn fetch(repo: &Repo) -> Result<Files, String> {
    let agent = agent();
    let (meta_url, raw) = match repo.host {
        Host::GitHub => (format!("https://api.github.com/repos/{}", repo.path), format!("https://raw.githubusercontent.com/{}", repo.path)),
        Host::GitLab => (format!("https://gitlab.com/api/v4/projects/{}", encode(&repo.path)), format!("https://gitlab.com/{}/-/raw", repo.path)),
    };
    let meta: Option<Value> = get(&agent, &meta_url).and_then(|t| serde_json::from_str(&t).ok());
    let description = meta.as_ref().and_then(|m| m["description"].as_str()).map(str::trim).filter(|d| !d.is_empty()).map(str::to_string);
    let branch = repo
        .branch
        .clone()
        .or_else(|| meta.as_ref().and_then(|m| m["default_branch"].as_str()).map(str::to_string))
        .unwrap_or_else(|| "main".to_string());
    let mut files = BTreeMap::new();
    let prefix = if repo.dir.is_empty() { String::new() } else { format!("{}/", repo.dir) };
    for name in WANTED {
        if name.eq_ignore_ascii_case("readme.md") && files.keys().any(|k: &String| k.eq_ignore_ascii_case("readme.md")) {
            continue;
        }
        if let Some(text) = get(&agent, &format!("{raw}/{branch}/{prefix}{name}")) {
            files.insert(name.to_string(), text);
        }
    }
    if meta.is_none() && files.is_empty() {
        return Err(format!("{} could not be read: is it public, and is the address right?", repo.web_url()));
    }
    Ok(Files { description, branch, files })
}

/// Whether a package of that name is published (`npm` or `pypi`); `false` when the registry cannot be asked.
pub fn published(registry: &str, name: &str) -> bool {
    let url = match registry {
        "npm" => format!("https://registry.npmjs.org/{}", name.replace('/', "%2F")),
        "pypi" => format!("https://pypi.org/pypi/{}/json", encode(name)),
        _ => return false,
    };
    agent().get(&url).call().is_ok_and(|r| r.status() == 200)
}

// ---- Detecting (pure) -------------------------------------------------------------------------------------------

/// The best server the files describe, or `None`. `published(registry, name)` says whether a package is on npm or
/// PyPI (the network in [`detect`], a stub in tests).
pub fn detect_from(repo: &Repo, files: &Files, published: &dyn Fn(&str, &str) -> bool) -> Option<Detected> {
    let readme = files.files.iter().find(|(k, _)| k.to_ascii_lowercase().starts_with("readme")).map(|(_, v)| v.as_str()).unwrap_or("");
    let mut found = files
        .files
        .get("server.json")
        .and_then(|t| from_server_json(t))
        .or_else(|| mcp_servers_block(readme).map(|(n, t, needs)| (Some(n), t, needs, "README mcpServers".to_string(), Confidence::High)))
        .or_else(|| files.files.get(".mcp.json").or(files.files.get("mcp.json")).and_then(|t| mcp_servers_json(t)).map(|(n, t, needs)| (Some(n), t, needs, ".mcp.json".to_string(), Confidence::High)))
        .or_else(|| claude_mcp_add(readme))
        .or_else(|| files.files.get("package.json").and_then(|t| from_package_json(t, readme)))
        .or_else(|| files.files.get("pyproject.toml").and_then(|t| from_pyproject(t, readme, repo, published)))?;
    // A README that tells people to install a command first only works once they have; a published package runs
    // without that step, so prefer it when the README's way is a bare command.
    if found.3 == "README claude mcp add" && matches!(&found.1, Transport::Stdio { command, .. } if !RUNNERS.contains(&command.as_str()))
        && let Some(better) = files.files.get("pyproject.toml").and_then(|t| from_pyproject(t, readme, repo, published)).filter(|b| b.4 >= Confidence::Medium)
    {
        found = (found.0.clone().or(better.0), better.1, better.2, better.3, better.4);
    }
    let (name, transport, mut needs, source, confidence) = found;
    for need in env_mentions(readme) {
        if !needs.iter().any(|n| n.name == need.name) && mentioned_in(&transport, &need.name) {
            needs.push(need);
        }
    }
    let name = server_name(name.as_deref().unwrap_or(repo.name()));
    let summary = summary_of(files.files.get("server.json").and_then(|t| serde_json::from_str::<Value>(t).ok()).as_ref(), files.description.as_deref(), readme);
    Some(Detected { name, transport: windows_runner(transport), summary, needs, source, confidence, repo: repo.web_url() })
}

/// Programs that fetch and run a package themselves.
const RUNNERS: [&str; 6] = ["npx", "uvx", "docker", "bunx", "pnpm", "cmd"];

type Found = (Option<String>, Transport, Vec<Need>, String, Confidence);

/// `server.json` of the MCP registry: the first package it can run, else its first remote.
fn from_server_json(text: &str) -> Option<Found> {
    let v: Value = serde_json::from_str(text).ok()?;
    let name = v["name"].as_str().map(|n| n.rsplit('/').next().unwrap_or(n).to_string());
    for package in v["packages"].as_array().into_iter().flatten() {
        let identifier = package["identifier"].as_str()?;
        let registry = package["registryType"].as_str().unwrap_or("");
        let hint = package["runtimeHint"].as_str();
        let (command, mut args) = match (registry, hint) {
            (_, Some(h)) => (h.to_string(), Vec::new()),
            ("npm", None) => ("npx".to_string(), vec!["-y".to_string()]),
            ("pypi", None) => ("uvx".to_string(), Vec::new()),
            ("oci", None) => ("docker".to_string(), vec!["run".into(), "-i".into(), "--rm".into()]),
            _ => continue,
        };
        let runtime = arguments(&package["runtimeArguments"]);
        let has_runtime = !runtime.is_empty();
        args.extend(runtime);
        // With runtime arguments, the package is named there (`--from Pkg[extra] script`); without, it follows.
        if !has_runtime {
            if command == "npx" && !args.iter().any(|a| a == "-y") {
                args.push("-y".into());
            }
            args.push(identifier.to_string());
        }
        args.extend(arguments(&package["packageArguments"]));
        let needs = needs_of(&package["environmentVariables"]);
        let env = needs.iter().map(|n| (n.name.clone(), format!("${{{}}}", n.name))).collect();
        if package["transport"]["type"].as_str().is_some_and(|t| t != "stdio")
            && let Some(url) = package["transport"]["url"].as_str()
        {
            return Some((name, Transport::Http { url: url.to_string(), headers: BTreeMap::new() }, needs, "server.json".into(), Confidence::High));
        }
        return Some((name, Transport::Stdio { command, args, env }, needs, "server.json".into(), Confidence::High));
    }
    let remote = v["remotes"].as_array()?.iter().find(|r| r["url"].as_str().is_some_and(|u| u.starts_with("http")))?;
    let needs = needs_of(&remote["headers"]);
    let headers = needs.iter().map(|n| (n.name.clone(), format!("${{{}}}", env_name(&n.name)))).collect();
    Some((name, Transport::Http { url: remote["url"].as_str()?.to_string(), headers }, needs, "server.json remote".into(), Confidence::High))
}

/// A header name as an environment variable (`X-Api-Key` → `X_API_KEY`).
fn env_name(header: &str) -> String {
    header.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

/// The registry's argument list as words (`named`: `--name value` or `--name=value`; `positional`: the value).
fn arguments(list: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for a in list.as_array().into_iter().flatten() {
        let value = a["value"].as_str().or(a["default"].as_str()).map(str::to_string);
        match a["type"].as_str() {
            Some("named") => {
                let Some(name) = a["name"].as_str() else { continue };
                out.push(name.to_string());
                if let Some(v) = value {
                    out.push(v);
                }
            }
            _ => out.extend(value),
        }
    }
    out
}

fn needs_of(list: &Value) -> Vec<Need> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Need {
                name: e["name"].as_str()?.to_string(),
                description: e["description"].as_str().unwrap_or_default().to_string(),
                required: e["isRequired"].as_bool().unwrap_or(false),
                secret: e["isSecret"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// The first ```json block of the README that holds `"mcpServers"`.
fn mcp_servers_block(readme: &str) -> Option<(String, Transport, Vec<Need>)> {
    code_blocks(readme).into_iter().filter(|b| b.contains("\"mcpServers\"")).find_map(|b| mcp_servers_json(&b))
}

/// The first server of a `{"mcpServers": {…}}` document.
fn mcp_servers_json(text: &str) -> Option<(String, Transport, Vec<Need>)> {
    let v: Value = serde_json::from_str(text.trim()).ok().or_else(|| serde_json::from_str(&without_trailing_commas(text)).ok())?;
    let (name, entry) = v["mcpServers"].as_object()?.iter().next()?;
    let strings = |m: &Value| -> BTreeMap<String, String> {
        m.as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default()
    };
    let transport = if let Some(url) = entry["url"].as_str().or(entry["serverUrl"].as_str()) {
        Transport::Http { url: url.to_string(), headers: strings(&entry["headers"]) }
    } else {
        let command = entry["command"].as_str()?.to_string();
        let args = entry["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        Transport::Stdio { command, args, env: strings(&entry["env"]) }
    };
    let pairs = match &transport {
        Transport::Stdio { env, .. } => env.clone(),
        Transport::Http { headers, .. } => headers.clone(),
    };
    let needs = pairs.iter().filter(|(_, v)| looks_like_placeholder(v)).map(|(k, _)| Need { name: k.clone(), description: String::new(), required: true, secret: true }).collect();
    Some((name.clone(), placeholders(transport), needs))
}

/// Values like `<your-key>`, `YOUR_API_KEY`, `sk-...`, `xxx` or empty are placeholders.
fn looks_like_placeholder(v: &str) -> bool {
    let t = v.trim();
    t.is_empty() || t.starts_with('<') || t.contains("your") || t.contains("YOUR") || t.contains("...") || t.contains("xxx") || t.contains("${")
}

/// Placeholder env values and headers become `${NAME}`, so the value comes from the environment or the user.
fn placeholders(transport: Transport) -> Transport {
    match transport {
        Transport::Stdio { command, args, env } => Transport::Stdio {
            command,
            args,
            env: env.into_iter().map(|(k, v)| if looks_like_placeholder(&v) && !v.contains("${") { (k.clone(), format!("${{{k}}}")) } else { (k, v) }).collect(),
        },
        Transport::Http { url, headers } => Transport::Http {
            url,
            headers: headers.into_iter().map(|(k, v)| if looks_like_placeholder(&v) && !v.contains("${") { (k.clone(), format!("${{{}}}", env_name(&k))) } else { (k, v) }).collect(),
        },
    }
}

fn without_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == ',' && chars[i + 1..].iter().find(|n| !n.is_whitespace()).is_some_and(|n| *n == '}' || *n == ']') {
            continue;
        }
        out.push(*c);
    }
    out
}

/// The fenced code blocks of a Markdown text (a `> ` quote prefix taken off).
fn code_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for raw in markdown.lines() {
        let line = raw.trim_start().trim_start_matches('>').trim_start_matches(' ');
        if line.starts_with("```") || line.starts_with("~~~") {
            match current.take() {
                Some(block) => blocks.push(block),
                None => current = Some(String::new()),
            }
            continue;
        }
        if let Some(block) = current.as_mut() {
            block.push_str(line);
            block.push('\n');
        }
    }
    blocks
}

/// Splits a shell line into words (single and double quotes; no expansion).
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            (None, c) => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

/// A `claude mcp add [options] <name> <url | command [args]>` line in the README.
fn claude_mcp_add(readme: &str) -> Option<Found> {
    for block in code_blocks(readme) {
        for line in block.lines() {
            let line = line.trim().trim_start_matches("$ ");
            let Some(rest) = line.strip_prefix("claude mcp add ") else { continue };
            let mut it = words(rest).into_iter().peekable();
            let (mut env, mut headers, mut http) = (BTreeMap::new(), BTreeMap::new(), false);
            let mut positional = Vec::new();
            while let Some(w) = it.next() {
                match w.as_str() {
                    "--" => {
                        positional.extend(it.by_ref());
                        break;
                    }
                    "--transport" | "-t" => http = it.next().is_some_and(|t| t != "stdio"),
                    "--scope" | "-s" => {
                        it.next();
                    }
                    "-e" | "--env" => {
                        if let Some((k, v)) = it.next().as_deref().and_then(|p| p.split_once('=')) {
                            env.insert(k.to_string(), v.to_string());
                        }
                    }
                    "-H" | "--header" => {
                        if let Some((k, v)) = it.next().as_deref().and_then(|p| p.split_once(':')) {
                            headers.insert(k.trim().to_string(), v.trim().to_string());
                        }
                    }
                    w if w.starts_with('-') && positional.is_empty() => {}
                    _ => positional.push(w),
                }
            }
            let mut positional = positional.into_iter();
            let (Some(name), Some(target)) = (positional.next(), positional.next()) else { continue };
            let needs: Vec<Need> = env.iter().chain(headers.iter()).filter(|(_, v)| looks_like_placeholder(v)).map(|(k, _)| Need { name: k.clone(), description: String::new(), required: true, secret: true }).collect();
            let (transport, confidence) = if http || target.starts_with("http://") || target.starts_with("https://") {
                (Transport::Http { url: target, headers }, Confidence::High)
            } else {
                let confidence = if RUNNERS.contains(&target.as_str()) { Confidence::High } else { Confidence::Medium };
                (Transport::Stdio { command: target, args: positional.collect(), env }, confidence)
            };
            return Some((Some(name), placeholders(transport), needs, "README claude mcp add".into(), confidence));
        }
    }
    None
}

fn mentions_mcp(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("mcp") || lower.contains("model context protocol")
}

/// `package.json` with a `bin`: `npx -y <name>`.
fn from_package_json(text: &str, readme: &str) -> Option<Found> {
    let v: Value = serde_json::from_str(text).ok()?;
    let name = v["name"].as_str()?.to_string();
    if v["bin"].is_null() || v["private"].as_bool() == Some(true) {
        return None;
    }
    let about = format!("{} {} {}", name, v["description"].as_str().unwrap_or_default(), v["keywords"]);
    let confidence = if mentions_mcp(&about) || v["dependencies"]["@modelcontextprotocol/sdk"].is_string() { Confidence::Medium } else if mentions_mcp(readme) { Confidence::Low } else { return None };
    let short = name.rsplit('/').next().unwrap_or(&name).to_string();
    Some((Some(short), Transport::Stdio { command: "npx".into(), args: vec!["-y".into(), name], env: BTreeMap::new() }, Vec::new(), "package.json".into(), confidence))
}

/// `pyproject.toml` with a script: `uvx [--from <pkg>[extra]] <script>`, from PyPI when published there, else from the
/// repository (`--from git+<url>`).
fn from_pyproject(text: &str, readme: &str, repo: &Repo, published: &dyn Fn(&str, &str) -> bool) -> Option<Found> {
    let doc: toml::Table = text.parse().ok()?;
    let project = doc.get("project")?.as_table()?;
    let package = project.get("name")?.as_str()?.to_string();
    let scripts = project.get("scripts").and_then(|s| s.as_table());
    let script = scripts.and_then(|s| s.keys().find(|k| k.to_ascii_lowercase().contains("mcp")).or_else(|| (s.len() == 1).then(|| s.keys().next()).flatten()))?.clone();
    let extra = project
        .get("optional-dependencies")
        .and_then(|o| o.as_table())
        .and_then(|o| o.keys().find(|k| k.to_ascii_lowercase().contains("mcp")).cloned());
    let deps = format!("{:?} {:?}", project.get("dependencies"), project.get("optional-dependencies"));
    let confidence = if script.to_ascii_lowercase().contains("mcp") || deps.contains("mcp") || deps.contains("fastmcp") {
        Confidence::Medium
    } else if mentions_mcp(readme) {
        Confidence::Low
    } else {
        return None;
    };
    let with_extra = |base: String| match &extra {
        Some(e) => format!("{base}[{e}]"),
        None => base,
    };
    let args = if published("pypi", &package) {
        if extra.is_none() && script == package { vec![script.clone()] } else { vec!["--from".into(), with_extra(package.clone()), script.clone()] }
    } else {
        let mut from = format!("git+{}", repo.web_url());
        if !repo.dir.is_empty() {
            from.push_str(&format!("#subdirectory={}", repo.dir));
        }
        let from = match &extra {
            Some(e) => format!("{}[{e}] @ {from}", package),
            None => from,
        };
        vec!["--from".into(), from, script.clone()]
    };
    let name = script.trim_end_matches("-mcp").trim_end_matches("_mcp").to_string();
    Some((Some(name), Transport::Stdio { command: "uvx".into(), args, env: BTreeMap::new() }, Vec::new(), "pyproject.toml".into(), confidence))
}

/// `SOME_API_KEY`-like names the README mentions, as values the server may need.
fn env_mentions(readme: &str) -> Vec<Need> {
    let mut out: Vec<Need> = Vec::new();
    for word in readme.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        let secret = ["_API_KEY", "_TOKEN", "_SECRET", "_KEY"].iter().any(|s| word.ends_with(s));
        if secret && word.len() > 5 && word.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') && !out.iter().any(|n| n.name == word) {
            out.push(Need { name: word.to_string(), description: "mentioned in the README".into(), required: false, secret: true });
        }
    }
    out
}

/// Whether the transport already refers to `name` (`${NAME}` or a key of that name).
fn mentioned_in(transport: &Transport, name: &str) -> bool {
    let placeholder = format!("${{{name}}}");
    match transport {
        Transport::Stdio { args, env, .. } => env.contains_key(name) || args.iter().any(|a| a.contains(&placeholder)),
        Transport::Http { url, headers } => url.contains(&placeholder) || headers.values().any(|v| v.contains(&placeholder)),
    }
}

/// A server name from a package or repository name: `io.github.x/flywizz-mcp` → `flywizz`, `@scope/mcp-server-git` → `git`.
pub fn server_name(raw: &str) -> String {
    let base = raw.rsplit('/').next().unwrap_or(raw).to_ascii_lowercase();
    let mut name: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    for affix in ["mcp-server-", "server-mcp-", "mcp-", "mcp_", "server-"] {
        if name.len() > affix.len() && name.starts_with(affix) {
            name = name[affix.len()..].to_string();
        }
    }
    for affix in ["-mcp-server", "-server-mcp", "-mcp", "_mcp", "-server"] {
        if name.len() > affix.len() && name.ends_with(affix) {
            name.truncate(name.len() - affix.len());
        }
    }
    let name = name.trim_matches(['-', '_']).chars().take(64).collect::<String>();
    if name.is_empty() || name == crate::hindsight::SERVER_NAME { format!("{name}-mcp").trim_start_matches('-').to_string() } else { name }
}

/// One or two sentences: `server.json`'s description, the repository's, else the README's first paragraph.
fn summary_of(server: Option<&Value>, description: Option<&str>, readme: &str) -> String {
    // The fuller of the two descriptions; they usually say the same thing in other words.
    let registry = server.and_then(|s| s["description"].as_str()).map(str::trim).filter(|t| !t.is_empty());
    let repo = description.map(str::trim).filter(|t| !t.is_empty());
    let best = match (registry, repo) {
        (Some(a), Some(b)) => Some(if b.len() > a.len() { b } else { a }.to_string()),
        (a, b) => a.or(b).map(str::to_string),
    };
    clip(&best.or_else(|| first_paragraph(readme)).unwrap_or_default(), SUMMARY_MAX)
}

/// The README's first paragraph of prose (no headings, badges, HTML, quotes or lists).
fn first_paragraph(readme: &str) -> Option<String> {
    let mut paragraph = String::new();
    let mut in_code = false;
    for line in readme.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let skip = t.starts_with('#') || t.starts_with('<') || t.starts_with('[') || t.starts_with('!') || t.starts_with('>') || t.starts_with('-') || t.starts_with('*') || t.starts_with('|') || t.starts_with('=');
        if t.is_empty() || skip {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(t);
    }
    (!paragraph.is_empty()).then_some(paragraph)
}

/// At most `max` characters, cut at a sentence or word end with `…`.
pub fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max - 1).collect();
    if let Some(end) = cut.rfind(". ").filter(|&i| i > max / 2) {
        return cut[..=end].to_string();
    }
    let at = cut.rfind(' ').filter(|&i| i > max / 2).unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end_matches([',', ';', ':']))
}

/// On Windows, `npx` (a .cmd script) needs `cmd /c` to be started by an agent; everything else runs as it is.
fn windows_runner(transport: Transport) -> Transport {
    match transport {
        Transport::Stdio { command, args, env } if cfg!(windows) && matches!(command.as_str(), "npx" | "pnpm" | "bunx") => {
            let mut all = vec!["/c".to_string(), command];
            all.extend(args);
            Transport::Stdio { command: "cmd".into(), args: all, env }
        }
        other => other,
    }
}

// ---- Asking an agent --------------------------------------------------------------------------------------------

/// The answer the agent is asked for.
#[derive(Debug, Deserialize)]
struct Answer {
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    needs: Vec<Need>,
}

/// The prompt that asks an agent for one server, with the repository's files (each cut to a few thousand characters).
pub fn agent_prompt(repo: &Repo, files: &Files) -> String {
    let mut prompt = format!(
        "Work out how to run the MCP server in the repository {url} so an MCP client can add it. Do not run, install or \
         change anything; read only what is below (you may read more of the repository on the web if you need to).\n\
         Answer with ONE JSON object and nothing else, of this shape:\n\
         {{\"name\": \"short-name\", \"summary\": \"one or two sentences on what it does\", \
         \"command\": \"program\", \"args\": [\"...\"], \"env\": {{\"NAME\": \"${{NAME}}\"}}, \
         \"url\": null, \"headers\": {{}}, \
         \"needs\": [{{\"name\": \"NAME\", \"description\": \"what it is\", \"required\": true, \"secret\": true}}]}}\n\
         Use command/args for a local (stdio) server, preferring a runner that needs no install step (npx -y <npm \
         package>, uvx <PyPI package> or uvx --from git+{url} <script>, docker run -i --rm <image>); use url (and \
         headers) instead for a hosted HTTP endpoint. Put every secret as ${{NAME}} and list it in needs. If the \
         repository has no MCP server, answer {{\"name\": \"\"}}.\n\nRepository description: {desc}\n",
        url = repo.web_url(),
        desc = files.description.as_deref().unwrap_or("(none)"),
    );
    let mut budget = 24_000usize;
    for (name, text) in &files.files {
        if budget < 500 {
            break;
        }
        let part: String = text.chars().take(budget.min(8_000)).collect();
        budget -= part.len();
        prompt.push_str(&format!("\n--- {name} ---\n{part}\n"));
    }
    prompt
}

/// Reads the agent's answer: the JSON object in its text (Claude's `--output-format json` wraps it in `result`).
pub fn parse_answer(repo: &Repo, output: &str) -> Result<Detected, String> {
    let text = serde_json::from_str::<Value>(output.trim()).ok().and_then(|v| v["result"].as_str().map(str::to_string)).unwrap_or_else(|| output.to_string());
    let start = text.find('{').ok_or("The agent did not answer with JSON")?;
    let end = text.rfind('}').ok_or("The agent did not answer with JSON")?;
    let answer: Answer = serde_json::from_str(&text[start..=end]).map_err(|e| format!("The agent's answer is not a server: {e}"))?;
    if answer.name.trim().is_empty() {
        return Err(format!("The agent found no MCP server in {}", repo.web_url()));
    }
    let transport = match (answer.url, answer.command) {
        (Some(url), _) if !url.is_empty() => Transport::Http { url, headers: answer.headers },
        (_, Some(command)) if !command.trim().is_empty() => Transport::Stdio { command, args: answer.args, env: answer.env },
        _ => return Err("The agent's answer has neither a command nor a url".into()),
    };
    let detected = Detected {
        name: server_name(&answer.name),
        transport: windows_runner(placeholders(transport)),
        summary: clip(&answer.summary, SUMMARY_MAX),
        needs: answer.needs,
        source: "agent".into(),
        confidence: Confidence::Medium,
        repo: repo.web_url(),
    };
    mcp::check(&managed(&detected, &BTreeMap::new(), true))?;
    Ok(detected)
}

/// Asks the installed agent CLI (Claude Code, else Codex) headless, in an empty folder, with a time limit.
fn ask_agent(repo: &Repo, files: &Files) -> Result<Detected, String> {
    let prompt = agent_prompt(repo, files);
    let dir = std::env::temp_dir().join(format!("bca-mcp-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let prompt_file = dir.join("prompt.txt");
    std::fs::write(&prompt_file, &prompt).map_err(|e| e.to_string())?;
    let found = |p: &str| which(p).is_some();
    let mut cmd = if found("claude") {
        let mut c = crate::platform::command("claude");
        c.args(["-p", "--output-format", "json", "--no-session-persistence", "--strict-mcp-config", "--mcp-config", r#"{"mcpServers":{}}"#, "--allowedTools", "WebFetch"]);
        c
    } else if found("codex") {
        let mut c = crate::platform::command("codex");
        c.args(["exec", "--skip-git-repo-check", "-"]);
        c
    } else {
        return Err("No agent CLI (Claude Code or Codex) is installed to read the repository".into());
    };
    let input = std::fs::File::open(&prompt_file).map_err(|e| e.to_string())?;
    cmd.current_dir(&dir).stdin(input).env_remove("CLAUDECODE").env_remove("BCA_ID");
    let limits = crate::subprocess::Limits { timeout: Duration::from_secs(180), max_bytes: 1 << 20, own_group: true };
    let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| format!("Could not start the agent: {e}"));
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?;
    if out.timed_out() {
        return Err("The agent took too long to read the repository".into());
    }
    parse_answer(repo, &String::from_utf8_lossy(&out.stdout))
}

fn which(program: &str) -> Option<std::path::PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into()).split(';').map(str::to_ascii_lowercase).collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        std::iter::once(String::new()).chain(exts.iter().cloned()).map(|e| dir.join(format!("{program}{e}"))).find(|p| p.is_file())
    })
}

// ---- Entry points -----------------------------------------------------------------------------------------------

/// Reads the repository and detects its server from the files alone (no agent).
///
/// # Errors
/// When the address is not a repository, it cannot be read, or nothing in it describes a server.
pub fn detect(url: &str) -> Result<Detected, String> {
    let repo = parse_url(url)?;
    let files = fetch(&repo)?;
    detect_from(&repo, &files, &published).ok_or_else(|| format!("Nothing in {} says how to run an MCP server", repo.web_url()))
}

/// [`detect`], and when that finds nothing or only a guess, the agent's reading of the same files. A guess is kept
/// when the agent cannot help.
///
/// # Errors
/// When neither finds a server.
pub fn detect_any(url: &str) -> Result<Detected, String> {
    let repo = parse_url(url)?;
    let files = fetch(&repo)?;
    let found = detect_from(&repo, &files, &published);
    if let Some(d) = &found
        && d.confidence >= Confidence::Medium
    {
        return Ok(d.clone());
    }
    match ask_agent(&repo, &files) {
        Ok(d) => Ok(d),
        Err(agent_error) => found.ok_or_else(|| format!("Nothing in {} says how to run an MCP server, and asking the agent failed: {agent_error}", repo.web_url())),
    }
}

/// The server as saved: `values` fill its `${NAME}`s that the user gave (the others stay, read from the environment
/// at launch).
pub fn managed(detected: &Detected, values: &BTreeMap<String, String>, all_projects: bool) -> Managed {
    let fill = |v: &String| -> String {
        let mut out = v.clone();
        for (k, value) in values.iter().filter(|(_, v)| !v.is_empty()) {
            out = out.replace(&format!("${{{k}}}"), value);
        }
        out
    };
    let transport = match &detected.transport {
        Transport::Stdio { command, args, env } => Transport::Stdio { command: command.clone(), args: args.iter().map(fill).collect(), env: env.iter().map(|(k, v)| (k.clone(), fill(v))).collect() },
        Transport::Http { url, headers } => Transport::Http { url: fill(url), headers: headers.iter().map(|(k, v)| (k.clone(), fill(v))).collect() },
    };
    Managed { name: detected.name.clone(), transport, all_projects, projects: Vec::new(), off_in: Vec::new(), summary: detected.summary.clone(), source: Some(detected.repo.clone()) }
}

/// Saves the detected server to BC Agents' list, for every project (or none, to turn it on per project).
///
/// # Errors
/// When it does not pass [`mcp::check`] or cannot be saved.
pub fn add(home: &Path, detected: &Detected, values: &BTreeMap<String, String>, all_projects: bool) -> Result<(), String> {
    mcp::upsert(home, managed(detected, values, all_projects))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> Repo {
        parse_url("https://github.com/victorlane/flywizz").unwrap()
    }

    fn files(pairs: &[(&str, &str)]) -> Files {
        Files { description: Some("Unofficial Python SDK and MCP server for the Wizz Air API.".into()), branch: "master".into(), files: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    const FLYWIZZ_SERVER: &str = r#"{"name": "io.github.victorlane/flywizz-mcp", "description": "Search Wizz Air flights from your AI agent. Unofficial.",
      "packages": [{"registryType": "pypi", "identifier": "Flywizz", "version": "0.1.0", "transport": {"type": "stdio"}, "runtimeHint": "uvx",
        "runtimeArguments": [{"type": "named", "name": "--from", "value": "Flywizz[mcp]"}, {"type": "positional", "value": "flywizz-mcp", "valueHint": "executable"}]}]}"#;

    #[test]
    fn addresses_name_a_repository_branch_and_folder() {
        let r = repo();
        assert_eq!((r.host, r.path.as_str(), r.branch, r.dir.as_str()), (Host::GitHub, "victorlane/flywizz", None, ""));
        assert_eq!(parse_url("git@github.com:victorlane/flywizz.git").unwrap().path, "victorlane/flywizz");
        assert_eq!(parse_url("github.com/victorlane/flywizz/").unwrap().path, "victorlane/flywizz");
        let tree = parse_url("https://github.com/modelcontextprotocol/servers/tree/main/src/git").unwrap();
        assert_eq!((tree.branch.as_deref(), tree.dir.as_str(), tree.name()), (Some("main"), "src/git", "git"));
        let gl = parse_url("https://gitlab.com/group/sub/proj/-/tree/dev/srv").unwrap();
        assert_eq!((gl.host, gl.path.as_str(), gl.branch.as_deref(), gl.dir.as_str()), (Host::GitLab, "group/sub/proj", Some("dev"), "srv"));
        assert!(parse_url("https://example.com/a/b").is_err());
        assert!(parse_url("https://github.com/only-owner").is_err());
    }

    #[test]
    fn server_json_wins_and_keeps_its_runtime_arguments() {
        let readme = "# Flywizz\n\nAn open-source unofficial API wrapper.\n\n```bash\nclaude mcp add flywizz flywizz-mcp\n```\n";
        let d = detect_from(&repo(), &files(&[("server.json", FLYWIZZ_SERVER), ("README.md", readme)]), &|_, _| true).unwrap();
        assert_eq!(d.name, "flywizz");
        assert_eq!(d.transport, Transport::Stdio { command: "uvx".into(), args: vec!["--from".into(), "Flywizz[mcp]".into(), "flywizz-mcp".into()], env: BTreeMap::new() });
        assert_eq!((d.source.as_str(), d.confidence), ("server.json", Confidence::High));
        assert_eq!(d.summary, "Unofficial Python SDK and MCP server for the Wizz Air API.");
        assert!(d.summary.chars().count() <= SUMMARY_MAX);
    }

    #[test]
    fn server_json_packages_without_hints_and_remotes() {
        let npm = r#"{"name":"x/weather","packages":[{"registryType":"npm","identifier":"@acme/weather-mcp","transport":{"type":"stdio"},
            "environmentVariables":[{"name":"WEATHER_API_KEY","isRequired":true,"isSecret":true,"description":"key"}]}]}"#;
        let d = detect_from(&repo(), &files(&[("server.json", npm)]), &|_, _| true).unwrap();
        let (command, args, env) = match d.transport {
            Transport::Stdio { command, args, env } => (command, args, env),
            other => panic!("{other:?}"),
        };
        let line = std::iter::once(command).chain(args).collect::<Vec<_>>().join(" ");
        assert!(line.ends_with("npx -y @acme/weather-mcp"), "{line}");
        assert_eq!(env["WEATHER_API_KEY"], "${WEATHER_API_KEY}");
        assert_eq!((d.needs[0].name.as_str(), d.needs[0].required, d.name.as_str()), ("WEATHER_API_KEY", true, "weather"));
        let remote = r#"{"name":"x/docs","remotes":[{"type":"streamable-http","url":"https://docs.example/mcp","headers":[{"name":"X-Api-Key","isRequired":true}]}]}"#;
        let d = detect_from(&repo(), &files(&[("server.json", remote)]), &|_, _| true).unwrap();
        assert_eq!(d.transport, Transport::Http { url: "https://docs.example/mcp".into(), headers: BTreeMap::from([("X-Api-Key".into(), "${X_API_KEY}".into())]) });
    }

    #[test]
    fn a_readme_mcp_servers_block_is_used_as_it_is() {
        let readme = "Intro.\n\n```json\n{\n  \"mcpServers\": {\n    \"tracker\": {\n      \"command\": \"uvx\",\n      \"args\": [\"tracker-mcp\"],\n      \"env\": {\"TRACKER_TOKEN\": \"<your token>\"},\n    }\n  }\n}\n```\n";
        let d = detect_from(&repo(), &files(&[("README.md", readme)]), &|_, _| false).unwrap();
        assert_eq!(d.name, "tracker");
        assert_eq!(d.transport, Transport::Stdio { command: "uvx".into(), args: vec!["tracker-mcp".into()], env: BTreeMap::from([("TRACKER_TOKEN".into(), "${TRACKER_TOKEN}".into())]) });
        assert_eq!(d.needs[0].name, "TRACKER_TOKEN");
        assert_eq!(d.confidence, Confidence::High);
    }

    #[test]
    fn claude_mcp_add_lines_give_http_or_a_command() {
        let readme = "```sh\n$ claude mcp add --transport http linear https://mcp.linear.app/mcp\n```";
        let d = detect_from(&repo(), &files(&[("README.md", readme)]), &|_, _| false).unwrap();
        assert_eq!((d.name.as_str(), d.transport.clone()), ("linear", Transport::Http { url: "https://mcp.linear.app/mcp".into(), headers: BTreeMap::new() }));
        let readme = "> ```bash\n> claude mcp add -s user -e GH_TOKEN=xxx gh -- npx -y gh-mcp --ro\n> ```";
        let d = detect_from(&repo(), &files(&[("README.md", readme)]), &|_, _| false).unwrap();
        let (cmd, args) = match &d.transport {
            Transport::Stdio { command, args, env } => {
                assert_eq!(env["GH_TOKEN"], "${GH_TOKEN}");
                (command.clone(), args.clone())
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(std::iter::once(cmd).chain(args).collect::<Vec<_>>().join(" ").trim_start_matches("cmd /c "), "npx -y gh-mcp --ro");
    }

    #[test]
    fn a_bare_readme_command_gives_way_to_the_published_package() {
        let pyproject = "[project]\nname = \"Flywizz\"\n[project.optional-dependencies]\nmcp = [\"mcp>=1.0.0\"]\n[project.scripts]\nflywizz-mcp = \"flywizz.mcp_server:main\"\n";
        let readme = "Flywizz.\n\n```bash\nclaude mcp add flywizz flywizz-mcp\n```\n";
        let published = detect_from(&repo(), &files(&[("README.md", readme), ("pyproject.toml", pyproject)]), &|r, n| r == "pypi" && n == "Flywizz").unwrap();
        assert_eq!(published.name, "flywizz");
        assert_eq!(published.transport, Transport::Stdio { command: "uvx".into(), args: vec!["--from".into(), "Flywizz[mcp]".into(), "flywizz-mcp".into()], env: BTreeMap::new() });
        let from_git = detect_from(&repo(), &files(&[("pyproject.toml", pyproject)]), &|_, _| false).unwrap();
        assert_eq!(from_git.transport, Transport::Stdio { command: "uvx".into(), args: vec!["--from".into(), "Flywizz[mcp] @ git+https://github.com/victorlane/flywizz".into(), "flywizz-mcp".into()], env: BTreeMap::new() });
    }

    #[test]
    fn package_json_with_a_bin_runs_through_npx() {
        let pkg = r#"{"name":"@acme/mcp-server-notes","bin":{"notes":"dist/index.js"},"description":"MCP server for notes"}"#;
        let d = detect_from(&repo(), &files(&[("package.json", pkg)]), &|_, _| true).unwrap();
        assert_eq!((d.name.as_str(), d.confidence), ("notes", Confidence::Medium));
        assert!(d.transport.summary().ends_with("npx -y @acme/mcp-server-notes"), "{}", d.transport.summary());
        assert!(detect_from(&repo(), &files(&[("package.json", r#"{"name":"left-pad","bin":"x.js"}"#)]), &|_, _| true).is_none());
        assert!(detect_from(&repo(), &files(&[("Cargo.toml", "[package]\nname=\"x\"")]), &|_, _| true).is_none());
    }

    #[test]
    fn names_summaries_and_readme_secrets() {
        assert_eq!(server_name("io.github.victorlane/flywizz-mcp"), "flywizz");
        assert_eq!(server_name("@modelcontextprotocol/server-git"), "git");
        assert_eq!(server_name("mcp-server-fetch"), "fetch");
        assert_eq!(server_name("My Tool!"), "my-tool");
        assert_eq!(server_name("mcp"), "mcp");
        let long = "word ".repeat(80);
        let clipped = clip(&long, SUMMARY_MAX);
        assert!(clipped.chars().count() <= SUMMARY_MAX && clipped.ends_with('…'), "{clipped}");
        assert_eq!(first_paragraph("# T\n\n[![b](x)](y)\n\nDoes things\nwell.\n\nMore."), Some("Does things well.".into()));
        let needs = env_mentions("Set `ACME_API_KEY` and ACME_API_KEY again, plus PATH.");
        assert_eq!(needs.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["ACME_API_KEY"]);
    }

    #[test]
    fn the_agents_answer_is_checked_like_a_typed_server() {
        let wrapped = serde_json::json!({"type": "result", "result": "Here:\n{\"name\":\"flywizz-mcp\",\"summary\":\"Wizz Air fares.\",\"command\":\"uvx\",\"args\":[\"--from\",\"Flywizz[mcp]\",\"flywizz-mcp\"]}"}).to_string();
        let d = parse_answer(&repo(), &wrapped).unwrap();
        assert_eq!((d.name.as_str(), d.source.as_str(), d.summary.as_str()), ("flywizz", "agent", "Wizz Air fares."));
        assert!(parse_answer(&repo(), r#"{"name":""}"#).unwrap_err().contains("no MCP server"));
        assert!(parse_answer(&repo(), r#"{"name":"x","url":"ftp://nope"}"#).is_err());
        assert!(parse_answer(&repo(), "no json here").is_err());
        let prompt = agent_prompt(&repo(), &files(&[("README.md", "hello")]));
        assert!(prompt.contains("--- README.md ---\nhello") && prompt.contains("https://github.com/victorlane/flywizz"));
    }

    #[test]
    fn saving_fills_the_values_given_and_keeps_the_rest_as_placeholders() {
        let d = Detected {
            name: "w".into(),
            transport: Transport::Stdio { command: "uvx".into(), args: vec!["w".into()], env: BTreeMap::from([("A".into(), "${A}".into()), ("B".into(), "${B}".into())]) },
            summary: "S".into(),
            needs: Vec::new(),
            source: "server.json".into(),
            confidence: Confidence::High,
            repo: "https://github.com/x/w".into(),
        };
        let m = managed(&d, &BTreeMap::from([("A".into(), "secret".into()), ("B".into(), String::new())]), true);
        assert_eq!(m.transport, Transport::Stdio { command: "uvx".into(), args: vec!["w".into()], env: BTreeMap::from([("A".into(), "secret".into()), ("B".into(), "${B}".into())]) });
        assert_eq!((m.summary.as_str(), m.source.as_deref(), m.all_projects), ("S", Some("https://github.com/x/w"), true));
    }
}
