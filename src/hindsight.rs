//! Project memory through Hindsight (https://hindsight.ai/oss/): every agent BC Agents starts in a project gets that
//! project's memory bank as an MCP server, so what one conversation learns the next can recall.
//!
//! The setting is `memory` in `<BCA_HOME>/settings.json`, off when missing. Turned on, BC Agents runs its own Hindsight
//! on `127.0.0.1` (the built-in server, below); `server` points it at one of the user's own instead.
//!
//! One bank per project: a git repository's worktrees share the bank of the repository, any other folder has its own.
//! Hindsight creates a bank on its first write, so BC Agents never calls the server to set up.
//!
//! Wired into Claude Code (`--mcp-config`), Codex (`-c mcp_servers.hindsight.url=…`) and opencode (its
//! `OPENCODE_CONFIG_CONTENT`). Nothing of the user's own configuration is written.
//!
//! ## The built-in server
//!
//! `uv` runs a pinned `hindsight-api` with every dependency resolved as published before [`EXCLUDE_NEWER`], so a
//! new release of anything in its tree is never pulled in. Its LLM provider is `none`: memories are stored as
//! searchable chunks and no key is needed. It listens on `127.0.0.1` only, on a port picked once and saved, so agents
//! started earlier keep reaching it across restarts. Its database is an embedded PostgreSQL instance named after the
//! home, so the app's and the terminal edition's servers, and a Hindsight the user runs, never share one. It is
//! started when memory is turned on, when the app starts and at each agent launch if it is not running, and stopped
//! when memory is turned off or moved to another server. Its log and process id are in `<BCA_HOME>/memory/`; `uv`'s
//! downloads (about 2.5 GB at the first start, with the search models) in `~/.bca/runtime/memory`.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::io::Write;
use std::process::Stdio;

/// The settings.json key.
const KEY: &str = "memory";

/// The MCP server's name in each agent.
pub const SERVER_NAME: &str = "hindsight";

/// What the built-in server runs.
const PACKAGE: &str = "hindsight-api==1.3.0";
/// Nothing published after this is resolved for it: 1.3.0 is from 2026-11-24, and its embedded database needs
/// pg0-embedded 0.18 (2026-11-26) for pgvector.
const EXCLUDE_NEWER: &str = "2026-11-27T00:00:00Z";
const PYTHON: &str = "3.11";
/// The local search models hindsight-api 1.3.0 loads (its defaults for embeddings and reranking).
const SEARCH_MODELS: [&str; 2] = ["BAAI/bge-small-en-v1.5", "hindsight-ai/hs-rerank-1"];

/// Whether both search models are already in the Hugging Face cache, so the server can start offline: no
/// network calls that a slow or rate-limited Hugging Face can hold up past Hindsight's 300 s startup limit.
fn models_cached() -> bool {
    let hub = std::env::var_os("HF_HOME")
        .map(|h| PathBuf::from(h).join("hub"))
        .unwrap_or_else(|| crate::platform::home_dir().join(".cache/huggingface/hub"));
    SEARCH_MODELS.iter().all(|model| {
        let dir = hub.join(format!("models--{}", model.replace('/', "--"))).join("snapshots");
        std::fs::read_dir(dir).is_ok_and(|mut snapshots| snapshots.next().is_some())
    })
}

/// The `memory` setting.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub enabled: bool,
    /// The user's own Hindsight server; `None` runs the built-in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The built-in server's port on 127.0.0.1, picked at its first start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Its embedded database's port, picked with it: PostgreSQL's usual 5432 is often taken already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_port: Option<u16>,
}

impl Settings {
    /// Where the memory server is: the user's own, else the built-in one once it has a port.
    pub fn server_url(&self) -> Option<String> {
        match &self.server {
            Some(server) => normalize_server(server).ok(),
            None => self.port.map(|port| format!("http://127.0.0.1:{port}")),
        }
    }

    /// Whether BC Agents runs the server itself.
    pub fn builtin(&self) -> bool {
        self.enabled && self.server.is_none()
    }
}

/// One project's memory: its bank and that bank's MCP endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memory {
    pub bank: String,
    pub endpoint: String,
}

fn settings_path(home: &Path) -> PathBuf {
    home.join("settings.json")
}

/// What an early build of the Memory page saved as `server` when the field was left as it was: Hindsight's usual
/// address, not a server the user chose. Read as the built-in server; a Hindsight of the user's own on that port is
/// reached as `http://127.0.0.1:8888`.
const EARLY_DEFAULT_SERVER: &str = "http://localhost:8888";

/// The saved setting of `home`; the default (off) when it is missing or unreadable.
pub fn load(home: &Path) -> Settings {
    let mut settings: Settings = std::fs::read_to_string(settings_path(home))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get(KEY).cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if settings.server.as_deref().and_then(|s| normalize_server(s).ok()).as_deref() == Some(EARLY_DEFAULT_SERVER) {
        settings.server = None;
    }
    settings
}

/// Saves the setting, keeping every other one in the file. An empty `server` means the built-in one.
///
/// # Errors
/// When `server` is not an http(s) address, or settings.json cannot be read or written.
pub fn save(home: &Path, settings: &Settings) -> Result<(), String> {
    let server = match settings.server.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(server) => Some(normalize_server(server)?),
        None => None,
    };
    let value = serde_json::to_value(Settings { server, ..settings.clone() }).map_err(|e| e.to_string())?;
    crate::launch::save_setting_in(&settings_path(home), KEY, value)
}

/// `server` without surrounding space or trailing slashes.
///
/// # Errors
/// When it does not start with `http://` or `https://`.
pub fn normalize_server(server: &str) -> Result<String, String> {
    let server = server.trim().trim_end_matches('/');
    if !(server.starts_with("http://") || server.starts_with("https://")) || server.contains(char::is_whitespace) {
        return Err(format!("The memory server address must start with http:// or https://: {server}"));
    }
    Ok(server.to_string())
}

/// The memory for an agent about to start in `cwd`; `None` while memory is off. Starts the built-in server first
/// when it is not running, without waiting for it to be ready.
pub fn for_dir(cwd: &str) -> Option<Memory> {
    let home = crate::agent::bca_home();
    if let Err(e) = ensure_builtin(&home) {
        eprintln!("bca: {e}");
    }
    let settings = load(&home);
    if let (true, Some(port)) = (settings.builtin(), settings.port) {
        wait_ready(&home, port, READY_WAIT);
    }
    for_dir_in(&home, cwd)
}

/// The memory bank `bank` (a custom bot's own, `bot-<name>`) for an agent about to start; `None` while memory is
/// off. Starts the built-in server first, as [`for_dir`] does.
pub fn for_bank(bank: &str) -> Option<Memory> {
    let home = crate::agent::bca_home();
    if let Err(e) = ensure_builtin(&home) {
        eprintln!("bca: {e}");
    }
    let settings = load(&home);
    if let (true, Some(port)) = (settings.builtin(), settings.port) {
        wait_ready(&home, port, READY_WAIT);
    }
    bank_in(&home, bank)
}

/// The memory of `bank` under `home`'s setting, starting nothing.
pub fn bank_in(home: &Path, bank: &str) -> Option<Memory> {
    let settings = load(home);
    if !settings.enabled {
        return None;
    }
    let server = settings.server_url()?;
    Some(Memory { endpoint: format!("{server}/mcp/{bank}/"), bank: bank.to_string() })
}

/// The memory conversation `name` in `cwd` has: its custom bot's own bank when it was started with one
/// (`app_session::Overrides`), else the project's.
pub fn for_agent_in(home: &Path, name: &str, cwd: &str) -> Option<Memory> {
    match crate::app_session::overrides(home, name).and_then(|o| o.memory_bank) {
        Some(bank) => bank_in(home, &bank),
        None => for_dir_in(home, cwd),
    }
}

/// How long a launch waits for the built-in server: a warm start takes about 9 s. An agent connects to its MCP
/// servers once, at its start, so one started earlier would never see the server.
const READY_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// Waits until the built-in server accepts connections, as long as its process lives and at most `timeout`.
/// Returns whether it is ready.
fn wait_ready(home: &Path, port: u16, timeout: std::time::Duration) -> bool {
    let address = (std::net::Ipv4Addr::LOCALHOST, port).into();
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(200)).is_ok() {
            return true;
        }
        if !process_alive(home) || std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// The memory for `cwd` under `home`'s setting, starting nothing.
pub fn for_dir_in(home: &Path, cwd: &str) -> Option<Memory> {
    let settings = load(home);
    if !settings.enabled {
        return None;
    }
    let server = settings.server_url()?;
    let bank = bank_id(&project_root(Path::new(cwd)));
    Some(Memory { endpoint: format!("{server}/mcp/{bank}/"), bank })
}

fn state_dir(home: &Path) -> PathBuf {
    home.join("memory")
}

fn pid_path(home: &Path) -> PathBuf {
    state_dir(home).join("server.pid")
}

/// The built-in server's log.
pub fn log_path(home: &Path) -> PathBuf {
    state_dir(home).join("server.log")
}

/// Whether the built-in server of `home` is running: its process is alive, or something answers on its port.
pub fn builtin_running(home: &Path, port: u16) -> bool {
    process_alive(home) || std::net::TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, port).into(), std::time::Duration::from_millis(200)).is_ok()
}

/// Whether the process recorded for `home`'s built-in server is alive.
fn process_alive(home: &Path) -> bool {
    std::fs::read_to_string(pid_path(home))
        .ok()
        .and_then(|pid| pid.trim().parse::<u32>().ok())
        .is_some_and(crate::platform::process_alive)
}

/// Starts the built-in server when memory is on, uses it, and it is not running. Picks and saves its port the first
/// time. Returns at once: the server takes seconds to start (minutes the first time, while `uv` downloads).
///
/// # Errors
/// When `uv` cannot be found, no port is free, or the server cannot be started.
pub fn ensure_builtin(home: &Path) -> Result<(), String> {
    let mut settings = load(home);
    if !settings.builtin() {
        return Ok(());
    }
    let (port, db_port) = match (settings.port, settings.db_port) {
        (Some(port), Some(db_port)) => (port, db_port),
        (port, db_port) => {
            let port = port.map_or_else(free_port, Ok)?;
            let db_port = db_port.map_or_else(free_port, Ok)?;
            settings.port = Some(port);
            settings.db_port = Some(db_port);
            save(home, &settings)?;
            (port, db_port)
        }
    };
    if builtin_running(home, port) {
        return Ok(());
    }
    let uv = find_uv().ok_or_else(|| format!("Built-in memory needs uv. Install it with: {UV_INSTALL}"))?;
    stop_database(home);
    start_builtin(home, &uv, (port, db_port), &runtime_dir())
}

/// The official way to install `uv` on this system.
pub const UV_INSTALL: &str = if cfg!(windows) {
    "powershell -ExecutionPolicy ByPass -c \"irm https://astral.sh/uv/install.ps1 | iex\""
} else {
    "curl -LsSf https://astral.sh/uv/install.sh | sh"
};

/// Where `uv` keeps what it downloads for the built-in server: shared by the app and the terminal edition.
fn runtime_dir() -> PathBuf {
    crate::platform::home_dir().join(".bca/runtime/memory")
}

fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|e| format!("No free port for the memory server: {e}"))
}

/// `uv` on the PATH BC Agents' sessions use: the login shell's last saved answer, the inherited one, then the usual
/// install folders. The login shell is not asked again here: this runs at every agent launch.
fn find_uv() -> Option<PathBuf> {
    let home = crate::platform::home_dir().to_string_lossy().into_owned();
    let saved = std::fs::read_to_string(crate::agent::bca_home().join("shell-path")).unwrap_or_default();
    let inherited = std::env::var("PATH").unwrap_or_default();
    let fallback = crate::clis::fallback_dirs(&home).join(&crate::platform::PATH_SEP.to_string());
    crate::clis::find_program(&crate::clis::merge_paths(&[saved.trim(), &inherited, &fallback]), &["uv"])
}

/// The embedded database instance of `home`'s server.
fn database_name(home: &Path) -> String {
    let digest = Sha256::digest(home.to_string_lossy().as_bytes());
    let hash: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("bca-memory-{hash}")
}

fn database_url(home: &Path, db_port: u16) -> String {
    format!("pg0://{}:{db_port}", database_name(home))
}

/// Stops `home`'s embedded PostgreSQL if it still runs. Hindsight stops it when it quits normally, but not when it
/// fails during startup or is killed, and the next start must not find it running on its own.
fn stop_database(home: &Path) {
    let instance = crate::platform::home_dir().join(".pg0/instances").join(database_name(home)).join("instance.json");
    let pid = std::fs::read_to_string(instance)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v["pid"].as_u64())
        .and_then(|pid| u32::try_from(pid).ok());
    if let Some(pid) = pid.filter(|&pid| crate::platform::process_alive(pid)) {
        terminate_and_wait(pid);
    }
}

/// Asks `pid` to quit, waits up to five seconds, then kills its process group.
fn terminate_and_wait(pid: u32) {
    crate::platform::terminate_pid(pid);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::platform::process_alive(pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if crate::platform::process_alive(pid) {
        crate::platform::kill_group_pid(pid);
    }
}

/// Starts `hindsight-api` through `uv` in its own process group, its output appended to the log, and records its
/// process id. `runtime` holds `uv`'s cache.
fn start_builtin(home: &Path, uv: &Path, (port, db_port): (u16, u16), runtime: &Path) -> Result<(), String> {
    let dir = state_dir(home);
    crate::platform::create_dir_mode(&dir, 0o700).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::create_dir_all(runtime).map_err(|e| format!("{}: {e}", runtime.display()))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(home))
        .map_err(|e| format!("{}: {e}", log_path(home).display()))?;
    writeln!(&log, "{START_MARK}").map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut command = crate::platform::command(uv);
    command
        .args(["tool", "run", "--python", PYTHON, "--exclude-newer", EXCLUDE_NEWER, "--from", PACKAGE, "hindsight-api"])
        .args(["--host", "127.0.0.1", "--port", &port.to_string(), "--log-level", "warning"])
        .env("UV_CACHE_DIR", runtime.join("uv-cache"))
        .env("HINDSIGHT_API_LLM_PROVIDER", "none")
        // As Hindsight's own Docker image runs it: no tokenizer threads that can deadlock, unbuffered and quiet output.
        // A first download of the search models can take longer than Hindsight's default 300 s on a slow line.
        .env("HINDSIGHT_API_MODEL_INIT_TIMEOUT", "1800")
        .env("TOKENIZERS_PARALLELISM", "false")
        .env("PYTHONUNBUFFERED", "1")
        .env("TRANSFORMERS_VERBOSITY", "error")
        .env("HF_HUB_VERBOSITY", "error")
        .env("HINDSIGHT_API_DATABASE_URL", database_url(home, db_port))
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err);
    if models_cached() {
        command.env("HF_HUB_OFFLINE", "1");
    }
    crate::platform::own_process_group(&mut command);
    let mut child = command.spawn().map_err(|e| format!("Starting the memory server failed: {e}"))?;
    std::fs::write(pid_path(home), child.id().to_string()).map_err(|e| e.to_string())?;
    // Reaped when it exits while this process lives (the app); a CLI that exits first leaves it to the system.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// What Hindsight writes when its startup gave up (it may then hang instead of exiting).
const STARTUP_FAILED: &str = "Application startup failed";

/// Written to the log before each start, so a report reads only the current start's lines.
const START_MARK: &str = "--- BC Agents starts the memory server ---";
/// Hindsight prints this once its Python environment is in place and the server itself starts.
const BANNER: &str = "Starting Hindsight API";
/// What the first start downloads, for the user: the Python environment (~2.3 GB) and the search models.
pub const FIRST_DOWNLOAD: &str = "about 2.5 GB";

/// Where the built-in server is in its start, for the Memory page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Not started by BC Agents (no process recorded).
    Idle,
    /// `uv` is putting Hindsight's environment in place: `bytes` written to its cache since this start.
    Downloading { bytes: u64 },
    /// Hindsight is starting: loading (or the first time, downloading) its search models. `log` is how much the
    /// log has grown since this start, so a caller can tell a start that moves from one that is stuck.
    Starting { models_downloading: bool, log: u64, percent: Option<u8> },
    /// It answers on its port.
    Ready,
    /// Its process is gone without answering; `reason` is the last error it wrote.
    Stopped { reason: String },
}

/// Reads where `home`'s built-in server on `port` is: its port, its process, its log and `uv`'s cache.
pub fn builtin_progress(home: &Path, port: u16) -> Progress {
    progress_in(home, port, &runtime_dir().join("uv-cache"))
}

fn progress_in(home: &Path, port: u16, cache: &Path) -> Progress {
    let address = (std::net::Ipv4Addr::LOCALHOST, port).into();
    if std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(200)).is_ok() {
        return Progress::Ready;
    }
    let Ok(pid) = std::fs::metadata(pid_path(home)) else { return Progress::Idle };
    let log = std::fs::read(log_path(home)).unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    let current = log.rsplit_once(START_MARK).map_or(log.as_ref(), |(_, after)| after);
    // `uv` can outlive a Hindsight that gave up, so its own words count as stopped too.
    if !process_alive(home) || current.contains(STARTUP_FAILED) {
        return Progress::Stopped { reason: last_error(current) };
    }
    match current.split_once(BANNER) {
        Some((_, after)) => Progress::Starting {
            models_downloading: last_bar(after).is_some_and(|bar| bar.starts_with("Fetching") || bar.starts_with("Downloading")),
            log: current.len() as u64,
            percent: last_bar(after).and_then(|bar| last_percent(&bar)),
        },
        None => Progress::Downloading { bytes: pid.modified().map(|since| bytes_since(cache, since)).unwrap_or(0) },
    }
}

/// The size of Hindsight's Python environment the first download fetches, to show how far it is.
const ENVIRONMENT_BYTES: u64 = 2_300_000_000;

impl Progress {
    /// How far the start is, from 0 to 1, for a progress bar: the environment download is the first 80%, the
    /// search models the next 15%, loading them the rest. `None` when there is nothing to measure.
    pub fn fraction(&self) -> Option<f32> {
        let percent = |p: &Option<u8>| f32::from(p.unwrap_or(0).min(100)) / 100.0;
        match self {
            Progress::Downloading { bytes } => Some(0.8 * (*bytes as f32 / ENVIRONMENT_BYTES as f32).min(0.99)),
            Progress::Starting { models_downloading: true, percent: p, .. } => Some(0.8 + 0.15 * percent(p)),
            Progress::Starting { percent: p, .. } => Some(0.95 + 0.04 * percent(p)),
            Progress::Ready => Some(1.0),
            Progress::Idle | Progress::Stopped { .. } => None,
        }
    }
}

/// The last progress bar line in `log` (`Fetching 10 files:  50%|█████ | 5/10`), as its last redraw left it.
fn last_bar(log: &str) -> Option<String> {
    let tail = &log[log.len().saturating_sub(8192)..];
    tail.split(['\r', '\n']).rev().map(str::trim).find(|line| line.contains("%|")).map(str::to_string)
}

/// The last progress percentage a progress bar wrote in `log` (`Fetching 10 files:  50%|█████`).
fn last_percent(log: &str) -> Option<u8> {
    let tail = &log[log.len().saturating_sub(4096)..];
    tail.rmatch_indices("%|").find_map(|(at, _)| {
        let digits: String = tail[..at].chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
        digits.parse::<u8>().ok().filter(|p| *p <= 100)
    })
}

/// Bytes of what was added to `cache` since `since`: only entries created after it are walked, so the gigabytes
/// already there are not read again on every look.
fn bytes_since(cache: &Path, since: std::time::SystemTime) -> u64 {
    fn total(path: &Path) -> u64 {
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => std::fs::read_dir(path).map(|entries| entries.flatten().map(|e| total(&e.path())).sum()).unwrap_or(0),
            Ok(m) => m.len(),
            Err(_) => 0,
        }
    }
    let new = |path: &Path| std::fs::symlink_metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t >= since);
    let Ok(buckets) = std::fs::read_dir(cache) else { return 0 };
    buckets
        .flatten()
        .map(|bucket| {
            let path = bucket.path();
            if !path.is_dir() {
                return if new(&path) { total(&path) } else { 0 };
            }
            std::fs::read_dir(&path)
                .map(|entries| entries.flatten().map(|e| e.path()).filter(|p| new(p)).map(|p| total(&p)).sum())
                .unwrap_or(0)
        })
        .sum()
}

/// The last error line of a start's log, without terminal colours; else its last line.
fn last_error(log: &str) -> String {
    let plain: String = {
        let mut out = String::with_capacity(log.len());
        let mut chars = log.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                // CSI: ESC [ … final byte in @..~
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                continue;
            }
            out.push(c);
        }
        out
    };
    let lines: Vec<&str> = plain.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let line = lines
        .iter()
        .rev()
        .find(|l| l.contains("Error") || l.contains("error:") || l.starts_with("error"))
        .or(lines.last())
        .copied()
        .unwrap_or("It exited without writing anything.");
    line.chars().take(300).collect()
}

/// Stops the built-in server of `home`, if it runs: asked to quit first (`uv` passes it on, and Hindsight then stops
/// its database), its whole process group killed if it is still there after five seconds; then its database, if
/// that is still up.
pub fn stop_builtin(home: &Path) {
    let path = pid_path(home);
    if let Some(pid) = std::fs::read_to_string(&path).ok().and_then(|pid| pid.trim().parse::<u32>().ok()) {
        if crate::platform::process_alive(pid) {
            terminate_and_wait(pid);
        }
    }
    let _ = std::fs::remove_file(path);
    stop_database(home);
}

/// The folder a bank belongs to: the main checkout of `cwd`'s git repository (so its worktrees share it), else
/// `cwd` itself.
pub fn project_root(cwd: &Path) -> PathBuf {
    crate::workspace::value(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(PathBuf::from)
        .and_then(|common| common.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| crate::platform::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()))
}

/// `bca-<folder name>-<8 hex of the path's SHA-256>`: readable in Hindsight's UI, distinct for two folders with the
/// same name, and only `[a-z0-9-]` so it is safe in the endpoint's path.
pub fn bank_id(root: &Path) -> String {
    let name = root.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let slug: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug: String = slug.chars().take(40).collect();
    let digest = Sha256::digest(root.to_string_lossy().as_bytes());
    let hash: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    if slug.is_empty() { format!("bca-{hash}") } else { format!("bca-{slug}-{hash}") }
}

/// The memory as one of the MCP servers an agent gets (`mcp::for_dir`).
pub fn server(memory: &Memory) -> crate::mcp::Server {
    let transport = crate::mcp::Transport::Http { url: memory.endpoint.clone(), headers: Default::default() };
    crate::mcp::Server { name: SERVER_NAME.to_string(), transport }
}

/// The memory alone, as an MCP server list.
pub fn memory_servers(memory: &Memory) -> crate::mcp::Servers {
    crate::mcp::Servers(vec![server(memory)])
}

/// Claude Code's `--mcp-config` value with the memory alone.
pub fn claude_mcp_config(memory: &Memory) -> String {
    crate::mcp::claude_config(&memory_servers(memory))
}

/// Codex's `-c` override (TOML) that adds the server for this run only.
pub fn codex_override(memory: &Memory) -> String {
    crate::mcp::codex_overrides(&memory_servers(memory)).remove(0)
}

/// The `mcp` entry merged into opencode's `OPENCODE_CONFIG_CONTENT`.
pub fn opencode_mcp(memory: &Memory) -> Value {
    crate::mcp::opencode_mcp(&memory_servers(memory))
}

/// What a new conversation is told about its memory, beside the other notes at its start.
pub fn session_note(memory: &Memory) -> String {
    let (server, bank) = (SERVER_NAME, memory.bank.as_str());
    format!(
        "This project has long-term memory: the MCP server {server} (bank {bank}). Before starting a task, recall what is known about it (a bank that is not found just has no memories yet); when you learn something later conversations should know (decisions, conventions, pitfalls, the user's preferences), retain it, one fact per memory. Never retain keys, tokens or passwords."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-hindsight-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bank_ids_are_readable_safe_and_distinct() {
        let a = bank_id(Path::new("/Users/v/code/BC Agents"));
        let b = bank_id(Path::new("/Users/v/other/BC Agents"));
        assert!(a.starts_with("bca-bc-agents-"), "{a}");
        assert_ne!(a, b);
        assert_eq!(a, bank_id(Path::new("/Users/v/code/BC Agents")));
        assert!(a.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        assert!(bank_id(Path::new("/")).starts_with("bca-"));
        assert!(bank_id(Path::new("/x/项目")).starts_with("bca-"));
    }

    #[test]
    fn off_by_default_and_saved_beside_other_settings() {
        let home = temp_home("settings");
        assert_eq!(for_dir_in(&home, "/tmp"), None);
        std::fs::write(home.join("settings.json"), r#"{"agent_permissions":"own"}"#).unwrap();
        let own = Settings { enabled: true, server: Some(" http://mem.local:8888/ ".into()), ..Settings::default() };
        save(&home, &own).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved["agent_permissions"], "own");
        assert_eq!(saved[KEY]["server"], "http://mem.local:8888");
        let memory = for_dir_in(&home, home.to_str().unwrap()).unwrap();
        assert_eq!(memory.endpoint, format!("http://mem.local:8888/mcp/{}/", memory.bank));
        save(&home, &Settings { enabled: false, ..own }).unwrap();
        assert_eq!(for_dir_in(&home, "/tmp"), None);
    }

    #[test]
    fn the_builtin_server_is_local_and_needs_a_port_first() {
        let home = temp_home("builtin");
        let mut settings = Settings { enabled: true, server: Some("  ".into()), ..Settings::default() };
        save(&home, &settings).unwrap();
        assert_eq!(load(&home), Settings { enabled: true, ..Settings::default() }, "an empty server is the built-in one");
        assert!(load(&home).builtin());
        assert_eq!(for_dir_in(&home, "/tmp"), None, "no port yet: nothing to point agents at");
        settings = Settings { enabled: true, port: Some(41234), ..Settings::default() };
        save(&home, &settings).unwrap();
        assert!(for_dir_in(&home, "/tmp").unwrap().endpoint.starts_with("http://127.0.0.1:41234/mcp/bca-"));
        assert!(!Settings { server: Some("http://x".into()), ..settings.clone() }.builtin());
        assert!(!Settings { enabled: false, ..settings }.builtin());
    }

    #[test]
    #[cfg(unix)]
    fn the_builtin_server_runs_pinned_on_loopback_and_stops() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("start");
        let runtime = home.join("runtime");
        let record = home.join("record");
        let uv = home.join("uv");
        std::fs::write(&uv, format!(
            "#!/bin/sh\necho \"$@\" > '{0}'\necho \"$UV_CACHE_DIR $HINDSIGHT_API_LLM_PROVIDER $HINDSIGHT_API_DATABASE_URL\" >> '{0}'\nexec sleep 30\n",
            record.display()
        )).unwrap();
        std::fs::set_permissions(&uv, std::fs::Permissions::from_mode(0o755)).unwrap();
        start_builtin(&home, &uv, (41235, 41236), &runtime).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !record.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let lines = std::fs::read_to_string(&record).unwrap();
        let (args, env) = lines.split_once('\n').unwrap();
        assert_eq!(
            args,
            "tool run --python 3.11 --exclude-newer 2026-11-27T00:00:00Z --from hindsight-api==1.3.0 hindsight-api --host 127.0.0.1 --port 41235 --log-level warning"
        );
        assert_eq!(env.trim(), format!("{} none pg0://{}:41236", runtime.join("uv-cache").display(), database_name(&home)));
        assert!(builtin_running(&home, 41235));
        stop_builtin(&home);
        assert!(!pid_path(&home).exists());
        assert!(!builtin_running(&home, 41235));
    }

    #[test]
    fn a_launch_waits_only_for_a_living_server() {
        let home = temp_home("wait");
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(wait_ready(&home, port, std::time::Duration::from_secs(5)), "listening: ready at once");
        drop(listener);
        // Port 1: nothing listens there, so no other test can make it answer (a freed port could be reused).
        let started = std::time::Instant::now();
        assert!(!wait_ready(&home, 1, std::time::Duration::from_secs(5)), "no process recorded: no wait");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn progress_follows_the_current_start_only() {
        let home = temp_home("progress");
        let cache = home.join("cache");
        std::fs::create_dir_all(cache.join("archive-v0/old")).unwrap();
        std::fs::write(cache.join("archive-v0/old/big"), vec![0u8; 4096]).unwrap();
        let free = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        assert_eq!(progress_in(&home, free, &cache), Progress::Idle);
        std::fs::create_dir_all(state_dir(&home)).unwrap();
        // An earlier start that failed, then this one, running as this test's process.
        std::fs::write(log_path(&home), format!("{START_MARK}\n\u{1b}[31mRuntimeError: old\u{1b}[0m\n{START_MARK}\n")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(pid_path(&home), std::process::id().to_string()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::create_dir_all(cache.join("archive-v0/new")).unwrap();
        std::fs::write(cache.join("archive-v0/new/part"), vec![0u8; 1000]).unwrap();
        assert_eq!(progress_in(&home, free, &cache), Progress::Downloading { bytes: 1000 }, "only what this start added");
        let mut log = std::fs::OpenOptions::new().append(true).open(log_path(&home)).unwrap();
        writeln!(log, "Starting Hindsight API...\nFetching 10 files:   0%|          | 0/10").unwrap();
        assert!(matches!(progress_in(&home, free, &cache), Progress::Starting { models_downloading: true, .. }));
        writeln!(log, "Fetching 10 files:  40%|\u{2588}\u{2588}\u{2588}\u{2588}      | 4/10").unwrap();
        let starting = progress_in(&home, free, &cache);
        assert!(matches!(starting, Progress::Starting { percent: Some(40), models_downloading: true, .. }), "{starting:?}");
        assert!((starting.fraction().unwrap() - 0.86).abs() < 0.001);
        // Downloaded, now loading: past the download phase.
        writeln!(log, "Fetching 10 files: 100%|\u{2588}| 10/10\nLoading weights:  50%|\u{2588}| 27/54").unwrap();
        let loading = progress_in(&home, free, &cache);
        assert!(matches!(loading, Progress::Starting { models_downloading: false, percent: Some(50), .. }), "{loading:?}");
        assert!(loading.fraction().unwrap() > 0.95);
        // Hindsight gave up while uv still runs: stopped, with its error.
        writeln!(log, "RuntimeError: Model/connection initialization did not complete within 300s.\nERROR:    Application startup failed. Exiting.").unwrap();
        assert!(matches!(progress_in(&home, free, &cache), Progress::Stopped { .. }));
        std::fs::write(pid_path(&home), "999999").unwrap();
        let reason = "RuntimeError: Model/connection initialization did not complete within 300s.";
        assert_eq!(progress_in(&home, free, &cache), Progress::Stopped { reason: reason.into() }, "the cause, not the exit line");
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert_eq!(progress_in(&home, listener.local_addr().unwrap().port(), &cache), Progress::Ready);
    }

    #[test]
    fn the_bar_moves_through_each_phase() {
        assert_eq!(Progress::Downloading { bytes: 0 }.fraction(), Some(0.0));
        assert!(Progress::Downloading { bytes: ENVIRONMENT_BYTES / 2 }.fraction().unwrap() > 0.39);
        assert!(Progress::Downloading { bytes: ENVIRONMENT_BYTES * 3 }.fraction().unwrap() < 0.8, "never past its phase");
        assert_eq!(Progress::Starting { models_downloading: false, log: 0, percent: Some(100) }.fraction(), Some(0.99));
        assert_eq!(Progress::Ready.fraction(), Some(1.0));
        assert_eq!(Progress::Idle.fraction(), None);
        assert_eq!(last_percent("a 10%| b\rFetching 7 files:  57%|\u{2588}\u{2588}"), Some(57));
        assert_eq!(last_percent("no bar here"), None);
    }

    #[test]
    fn the_last_error_is_read_without_colours() {
        assert_eq!(last_error("a\n\u{1b}[31mValueError: bad\u{1b}[0m\nfinal line\n"), "ValueError: bad");
        assert_eq!(last_error("just this\n"), "just this");
        assert_eq!(last_error(""), "It exited without writing anything.");
    }

    #[test]
    fn each_home_gets_its_own_database() {
        assert_ne!(database_name(Path::new("/u/.bca/app")), database_name(Path::new("/u/.bca")));
        assert_eq!(database_url(Path::new("/u/.bca/app"), 5555), format!("pg0://{}:5555", database_name(Path::new("/u/.bca/app"))));
        assert!(database_name(Path::new("/u/.bca/app")).starts_with("bca-memory-"));
    }

    #[test]
    fn the_early_default_server_is_the_builtin_one() {
        let home = temp_home("early");
        std::fs::write(home.join("settings.json"), r#"{"memory":{"enabled":false,"server":"http://localhost:8888"}}"#).unwrap();
        assert_eq!(load(&home), Settings::default());
        let on = Settings { enabled: true, ..load(&home) };
        assert!(on.builtin(), "turned on, it runs the built-in server instead of asking whatever is on port 8888");
        save(&home, &on).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved[KEY].get("server"), None, "and the next save drops it");
        save(&home, &Settings { server: Some("http://127.0.0.1:8888".into()), ..on }).unwrap();
        assert_eq!(load(&home).server.as_deref(), Some("http://127.0.0.1:8888"));
    }

    #[test]
    fn rejects_a_server_that_is_not_http() {
        assert!(normalize_server("localhost:8888").is_err());
        assert!(normalize_server("http://a b").is_err());
        assert_eq!(normalize_server("https://m.example/").unwrap(), "https://m.example");
    }

    #[test]
    fn launch_fragments_point_at_the_bank() {
        let memory = Memory { bank: "bca-p-1".into(), endpoint: "http://localhost:8888/mcp/bca-p-1/".into() };
        let claude: Value = serde_json::from_str(&claude_mcp_config(&memory)).unwrap();
        assert_eq!(claude["mcpServers"][SERVER_NAME]["url"], memory.endpoint);
        assert_eq!(claude["mcpServers"][SERVER_NAME]["type"], "http");
        assert_eq!(codex_override(&memory), r#"mcp_servers.hindsight.url="http://localhost:8888/mcp/bca-p-1/""#);
        assert_eq!(opencode_mcp(&memory)[SERVER_NAME]["type"], "remote");
        assert!(session_note(&memory).contains("bca-p-1"));
    }

    #[test]
    fn worktrees_share_their_repository_bank() {
        let root = temp_home("git");
        let git = |dir: &Path, args: &[&str]| {
            let ok = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
        git(&repo, &["worktree", "add", "-q", "../wt"]);
        let main = project_root(&repo);
        assert_eq!(project_root(&root.join("wt")), main);
        assert_eq!(project_root(&repo.join(".git")).file_name(), main.file_name());
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(project_root(&plain), crate::platform::canonicalize(&plain).unwrap());
    }
}
