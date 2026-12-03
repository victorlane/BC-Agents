//! One agent = one tmux session on the app's own socket. Creating, resuming and ending them.

use crate::platform::Canonical;
use crate::app_statusline as statusline;
use crate::agent::{self, Agent, Kind, LaunchIntent, Res, now_secs};
pub use crate::branch::Place;
use crate::commands::write_claude_hooks;
use crate::mcp::Servers;
use crate::launch::{agent_command_with, model_flags, resume_command};
use crate::menu::record_recent;
use crate::status::Status;
use crate::tmux::{Tmux, run_command};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    /// Holds agents/, tasks.json, layouts/, recent.json, tmux.conf, claude-hooks.json, statusline.sh, claude-statusline.json.
    pub home: PathBuf,
    pub socket: String,
    /// The `bca` binary the agents' hooks call.
    pub bca_bin: String,
    /// The `statusLine` command in the user's own `~/.claude/settings.json`, read once at start (APP-SPEC-B3).
    pub user_statusline: Option<String>,
}

/// An absent state file is normal on first use. Decoding and other I/O failures must reach the caller.
pub fn read_optional_text(path: &Path) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let (mut file, _) = match open_regular_file(path) {
        Ok(opened) => opened,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(Some(text))
}

/// Metadata used by desktop watchers to notice replacements and in-place changes.
#[derive(Debug, Eq, PartialEq)]
pub struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let m = std::fs::metadata(path)?;
        let (device, inode, modified, changed) = crate::platform::file_identity(&m);
        Ok(Self { device, inode, size: m.len(), modified, changed })
    }

    /// Whether a change made after this stamp was read could leave it as it is. File systems stamp with a clock
    /// that may be coarse (Linux updates a folder's times every few milliseconds, some file systems every second or
    /// two), so a change in the same tick as the last one keeps the same time; one well after it cannot.
    pub fn may_hide_changes(&self, now: std::time::SystemTime) -> bool {
        const CLOCK_TICK: std::time::Duration = std::time::Duration::from_secs(2);
        let (secs, nanos) = self.modified;
        let Ok(secs) = u64::try_from(secs) else { return false };
        let modified = std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos.clamp(0, 999_999_999) as u32);
        match now.duration_since(modified) {
            Ok(age) => age < CLOCK_TICK,
            // Stamped ahead of this clock: a change now gets an earlier time, unless it is within the same tick.
            Err(ahead) => ahead.duration() < CLOCK_TICK,
        }
    }
}

fn open_regular_file(path: &Path) -> std::io::Result<(std::fs::File, u64)> {
    use std::fs::OpenOptions;
    use std::io::{Error, ErrorKind};
    let file = crate::platform::open_nonblocking(OpenOptions::new().read(true)).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(Error::new(ErrorKind::InvalidData, format!("not a regular file: {}", path.display())));
    }
    Ok((file, meta.len()))
}

/// Read a size-limited app record without waiting for a pipe writer.
pub(crate) fn read_bounded_record(path: &Path, limit: usize, too_large: &'static str) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind, Read};
    let (file, size) = open_regular_file(path)?;
    if size > limit as u64 {
        return Err(Error::new(ErrorKind::InvalidData, too_large));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Error::new(ErrorKind::InvalidData, too_large));
    }
    Ok(bytes)
}

/// Publish one complete version, even when multiple threads save in the same directory. A reader sees the old
/// file or the new one, never part of one. An existing file keeps its mode.
pub fn write_atomic(dest: &Path, text: &str) -> Result<(), String> {
    write_atomic_mode(dest, text, None, false)
}

/// `write_atomic` for a file only its owner may read (credentials): the new version is `0600` from its first byte,
/// whatever mode the old one had.
pub fn write_atomic_private(dest: &Path, text: &str) -> Result<(), String> {
    write_atomic_mode(dest, text, Some(0o600), false)
}

/// `write_atomic_private` that has reached the disk, file and folder entry, before it returns: for a decision that
/// is acknowledged once written (a task sign-off).
pub(crate) fn write_durable_private(dest: &Path, text: &str) -> Result<(), String> {
    write_atomic_mode(dest, text, Some(0o600), true)
}

fn write_atomic_mode(dest: &Path, text: &str, forced: Option<u32>, durable: bool) -> Result<(), String> {
    use std::fs::{self, OpenOptions};
    use std::io::{ErrorKind, Write};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = dest.parent().ok_or_else(|| format!("missing parent for {}", dest.display()))?;
    let mode = match dest.symlink_metadata() {
        _ if forced.is_some() => forced,
        Ok(meta) if meta.is_file() => Some(crate::platform::mode_of(&meta) & 0o777),
        Ok(_) => None,
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(format!("inspect {} failed: {e}", dest.display())),
    };
    let (tmp, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".bca-write-{}-{id}.tmp", std::process::id()));
        if path == dest {
            continue;
        }
        let mut options = OpenOptions::new();
        crate::platform::open_mode(options.write(true).create_new(true), mode.unwrap_or(0o666));
        match options.open(&path) {
            Ok(file) => break (path, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create temporary file for {} failed: {e}", dest.display())),
        }
    };
    let result = (|| {
        file.write_all(text.as_bytes())?;
        if let Some(mode) = mode {
            crate::platform::set_file_mode(&file, mode)?;
        }
        if durable {
            file.sync_all()?;
        }
        drop(file);
        fs::rename(&tmp, dest)?;
        if durable {
            crate::platform::sync_dir(parent)?;
        }
        Ok::<(), std::io::Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("save {} failed: {e}", dest.display()))
}

/// The desktop app's tmux server: `bca-app`, or a `bca-app-…` one an app was pointed at for development or
/// tests. A conversation there lives in a session of its own name; the terminal workbench's layout (one `bca`
/// session, a sidebar pane in every window) is for the workbench's own server.
pub fn app_socket(socket: &str) -> bool {
    socket == "bca-app" || socket.starts_with("bca-app-")
}

/// Marks the app's server (`conf_text`, and again at every launch for a server an older app started), so a CLI
/// pointed at it under another name (`BCA_APP_SOCKET`) knows it too.
const APP_MARK: &str = "@bca_app";

/// Whether `tmux` is the desktop app's server: by its name (`app_socket`), the app's own socket setting, or the mark
/// the app leaves on it.
pub fn is_app_server(tmux: &Tmux) -> bool {
    app_socket(&tmux.socket)
        || std::env::var("BCA_APP_SOCKET").is_ok_and(|s| s == tmux.socket)
        || tmux.run(["show-options", "-gqv", APP_MARK]).is_ok_and(|v| v.trim() == "1")
}

/// The app's settings as a CLI started inside it sees them (`BCA_HOME`, `BCA_SOCKET`, `BCA_APP_BCA`).
pub fn cli_config() -> Config {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let user_home = var("HOME").unwrap_or_default();
    Config {
        home: var("BCA_HOME").map(Into::into).unwrap_or_else(|| Path::new(&user_home).join(".bca/app")),
        socket: var("BCA_SOCKET").unwrap_or_else(|| "bca-app".into()),
        // This CLI itself runs, so it stands in for the app's bundled copy when nothing is set.
        bca_bin: crate::clis::resolve_bca(
            var("BCA_APP_BCA").as_deref(),
            std::env::current_exe().ok().as_deref(),
            &user_home,
            &var("PATH").unwrap_or_default(),
        )
        .unwrap_or_else(|| "bca".into()),
        user_statusline: statusline::user_command_from_file(&Path::new(&user_home).join(".claude/settings.json")),
    }
}

/// Size of a freshly created session; the first attached terminal resizes it.
const NEW_COLS: &str = "120";
const NEW_ROWS: &str = "40";

/// tmux turns `.` and `:` in a session name into `_`, so `attach -t =<agent name>` would miss it.
pub fn session_name(agent_name: &str) -> String {
    agent_name.replace(['.', ':'], "_")
}

/// `=` makes tmux match the name exactly instead of by prefix.
pub fn exact_target(agent_name: &str) -> String {
    format!("={}", session_name(agent_name))
}

/// Windows: records written before ids were session-qualified (`tmux::ids`) keep psmux's bare `%1` / `@1`, which
/// every session shares. Each such record whose session is still there gets its ids qualified through that session,
/// so its conversation opens again. Returns how many were updated. Elsewhere it does nothing.
pub fn qualify_legacy_ids(tmux: &Tmux) -> usize {
    if !cfg!(windows) {
        return 0;
    }
    let Ok(_lock) = agent::lock() else { return 0 };
    let mut updated = 0;
    for record in agent::list().0 {
        let Some(pane) = record.pane_id.clone().filter(|p| p.starts_with('%')) else { continue };
        let session = exact_target(&record.name);
        let Ok(found) = tmux.run(["display-message", "-p", "-t", &format!("{session}:.{pane}"), "#{pane_id} #{window_id}"]) else {
            continue;
        };
        if let Some((pane_id, window_id)) = found.trim().split_once(' ')
            && pane_id.starts_with('=')
            && agent::save(&Agent { pane_id: Some(pane_id.to_string()), window_id: Some(window_id.to_string()), ..record }).is_ok()
        {
            updated += 1;
        }
    }
    updated
}

/// Resolve the named conversation and its active pane together. For a missing target,
/// tmux display-message can succeed with empty output; attaching to "" picks another session.
pub fn attachment_target(tmux: &Tmux, agent: &Agent) -> Res<(String, String)> {
    match reclaim_moved(tmux, agent) {
        // Only the workbench can move this one: say how, instead of "can't find session".
        Err(e) if e.starts_with(WORKBENCH_ONLY) => return Err(e),
        Err(e) => eprintln!("bca-app: could not give {} its own session back: {e}", agent.name),
        Ok(_) => {}
    }
    let target = format!("{}:", exact_target(&agent.name));
    let actual = tmux.run(["display-message", "-p", "-t", &target, "#{session_id} #{pane_id}"])?;
    let (session, pane) = actual.trim().split_once(' ').ok_or("The session is not reattached yet")?;
    // `$3` from tmux; psmux's session-qualified `=name` (`tmux::ids`).
    if !(session.starts_with('$') || session.starts_with('=')) || Some(pane) != agent.pane_id.as_deref() {
        return Err("The session's pane has changed; reconnect".into());
    }
    Ok((session.to_string(), pane.to_string()))
}

/// A conversation whose own session is gone while its pane still runs elsewhere on the server: the terminal
/// workbench's `bca` session, where `bca new` used to put conversations it started on the app's server (and where
/// the workbench's split actions move panes). The app opens a conversation by its session name, so such a pane could
/// not be opened ("can't find session"). The pane moves into a session of its name again, and a workbench sidebar
/// left alone in its old window goes. Returns whether it moved one.
pub fn reclaim_moved(tmux: &Tmux, agent: &Agent) -> Res<bool> {
    if agent.pane_id.is_none() || !plain_name(&agent.name) || tmux.run(["has-session", "-t", &exact_target(&agent.name)]).is_ok() {
        return Ok(false);
    }
    let _starting = tmux.start_lock()?;
    let Some(current) = agent::load(&agent.name)? else { return Ok(false) };
    if current.pane_id != agent.pane_id {
        return Ok(false);
    }
    reclaim_locked(tmux, &current)
}

/// Only a name `agent::is_safe_name` accepts goes into the tmux format and command below.
fn plain_name(name: &str) -> bool {
    agent::is_safe_name(name)
}

/// `reclaim_moved` for a caller holding `Tmux::start_lock` (launches, Resume and Close hold it too), with `record`
/// read under that lock: after a tmux restart a launch clears pane ids the new server may reuse (`forget_lost_panes`),
/// so the id is current. The pane must be in the workbench's session and claimed by no other record; that check and
/// the move are one tmux command, so nothing moves it in between.
fn reclaim_locked(tmux: &Tmux, record: &Agent) -> Res<bool> {
    let name = &record.name;
    let own = exact_target(name);
    let Some(pane) = record.pane_id.clone() else { return Ok(false) };
    if !plain_name(name) || tmux.run(["has-session", "-t", &own]).is_ok() {
        return Ok(false);
    }
    if agent::list().0.iter().filter(|a| a.pane_id.as_deref() == Some(pane.as_str())).count() != 1 {
        return Ok(false);
    }
    let Ok(found) = tmux.run(["display-message", "-p", "-t", &pane, "#{pane_dead} #{window_id} #{session_name}"]) else {
        return Ok(false);
    };
    let [dead, old_window, session] = found.trim().splitn(3, ' ').collect::<Vec<_>>()[..] else { return Ok(false) };
    if dead != "0" || session != crate::tmux::SESSION {
        return Ok(false);
    }
    match owns(tmux, &pane, record) {
        Owner::Yes => {}
        Owner::No => return Ok(false),
        Owner::Unconfirmed => {
            let detail = serde_json::json!({ "name": name, "socket": tmux.socket, "tmux": tmux.bin().to_string_lossy() });
            return Err(format!("{WORKBENCH_ONLY}{detail}"));
        }
    }
    let old_window = old_window.to_string();
    // The session needs a window to exist; a placeholder holds it while the pane moves in, then goes.
    let placeholder = tmux.run([
        "new-session", "-d", "-P", "-F", "#{window_id}", "-s", &session_name(name), "-x", NEW_COLS, "-y", NEW_ROWS,
        "-c", &record.cwd, "sleep 30",
    ])?;
    let in_workbench = format!("#{{==:#{{session_name}},{}}}", crate::tmux::SESSION);
    let moved = tmux.run(["if-shell", "-F", "-t", &pane, &in_workbench, &format!("break-pane -d -s {pane} -t '{own}:'"), ""]);
    let now = tmux.run(["display-message", "-p", "-t", &pane, "#{session_name} #{window_id}"]).unwrap_or_default();
    let window = now.trim().strip_prefix(&format!("{} ", session_name(name))).map(str::to_string);
    let _ = tmux.run(["kill-window", "-t", placeholder.trim()]);
    moved?;
    let Some(window) = window else { return Ok(false) };
    for option in ["allow-rename", "automatic-rename"] {
        let _ = tmux.run(["set-option", "-w", "-t", &window, option, "off"]);
    }
    // A workbench sidebar now alone in the old window goes. Whether it is still alone is asked again by tmux when it
    // removes it, so a conversation joined there meanwhile keeps its sidebar.
    let left = tmux.run(["list-panes", "-t", &old_window, "-F", "#{pane_id} #{pane_start_command}"]).unwrap_or_default();
    if let [(sidebar, command)] = left.lines().filter_map(|l| l.split_once(' ')).collect::<Vec<_>>()[..]
        && workbench_sidebar(command)
    {
        let _ = tmux.run(["if-shell", "-F", "-t", &old_window, "#{==:#{window_panes},1}", &format!("kill-pane -t {sidebar}"), ""]);
    }
    let _lock = agent::lock()?;
    if let Some(latest) = agent::load(name)?
        && latest.pane_id.as_deref() == Some(pane.as_str())
    {
        agent::save(&Agent { window_id: Some(window), ..latest })?;
    }
    Ok(true)
}

/// What tmux shows about whether a workbench pane is a conversation's own.
#[derive(Debug, PartialEq, Eq)]
enum Owner {
    Yes,
    No,
    /// Marked as a conversation's, with no identity to read: left to the workbench, see `WORKBENCH_ONLY`.
    Unconfirmed,
}

/// Starts the error `reclaim_locked` gives for an `Owner::Unconfirmed` pane, followed by JSON with the conversation's
/// `name`, the server's `socket` and the `tmux` program driving it; the retired Tauri app turned it into how to open
/// the workbench and use or end that shell there.
pub const WORKBENCH_ONLY: &str = "workbench-only:";

/// Positive evidence that `pane` is `record`'s, not one a restarted server gave the same id (the workbench's home
/// pane, another conversation): BCA_ID in its process's environment, which every launch sets, says whose it is.
/// A process whose environment macOS does not show (its own binaries, such as the stock /bin/zsh of a terminal
/// conversation) carries no identity BC Agents can read: window titles and status marks come from the same records,
/// and start times can match a shell that took over a stale id. Such a marked pane is `Unconfirmed`: the app does
/// not move or end it, and says how to keep using or close it in the workbench.
fn owns(tmux: &Tmux, pane: &str, record: &Agent) -> Owner {
    match pane_owner(tmux, pane) {
        Some(owner) if owner == record.name => Owner::Yes,
        Some(_) => Owner::No,
        None => {
            let mark = tmux.run(["display-message", "-p", "-t", pane, "#{@bca_status}"]).unwrap_or_default();
            if mark.trim().is_empty() { Owner::No } else { Owner::Unconfirmed }
        }
    }
}

/// The conversation a pane was started for: `BCA_ID` in the environment of the pane's process (`new_session_args`,
/// `open_agent_window` and Resume all set it). `None` when it has none or it cannot be read.
fn pane_owner(tmux: &Tmux, pane: &str) -> Option<String> {
    let pid = tmux.run(["display-message", "-p", "-t", pane, "#{pane_pid}"]).ok()?;
    let pid: u32 = pid.trim().parse().ok()?;
    let environ = std::fs::read(format!("/proc/{pid}/environ")).map(|bytes| {
        bytes.split(|b| *b == 0).map(|v| String::from_utf8_lossy(v).into_owned()).collect::<Vec<_>>()
    });
    let vars = match environ {
        Ok(vars) => vars,
        // Windows exposes no other process's environment; the pane stays unconfirmed (see `owns`).
        Err(_) if cfg!(windows) => return None,
        // macOS has no /proc: `ps -E` prints the command followed by its environment.
        Err(_) => {
            let mut ps = crate::platform::command("ps");
            ps.args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()]);
            run_command(ps).ok()?.split_whitespace().map(str::to_string).collect()
        }
    };
    vars.iter().rev().find_map(|v| v.strip_prefix("BCA_ID=")).map(str::to_string)
}

/// The workbench's sidebar pane as tmux reports its start command: `"'<…>/bca' sidebar"`, the
/// `tmux::sidebar_command` text in double quotes.
fn workbench_sidebar(command: &str) -> bool {
    let command = command.trim();
    let command = command.strip_prefix('"').and_then(|c| c.strip_suffix('"')).unwrap_or(command);
    // PowerShell's call operator on Windows (`launch::shell_line`).
    let command = command.strip_prefix("& ").unwrap_or(command);
    command
        .strip_suffix(" sidebar")
        .and_then(|program| program.strip_prefix('\'').and_then(|p| p.strip_suffix('\'')))
        .is_some_and(|path| Path::new(path).file_name().is_some_and(|f| f == "bca" || f.eq_ignore_ascii_case("bca.exe")))
}

/// Config the app writes before it starts a tmux server (APP-SPEC-A1 §1).
pub fn conf_text() -> String {
    "\
set -g mouse on
set -g @bca_app 1
set -g status off
set -s escape-time 10
set -g history-limit 50000
set -g default-terminal \"tmux-256color\"
set -as terminal-features \",*:RGB\"
set -as terminal-features \",*:extkeys\"
set -as terminal-features \",*:hyperlinks\"
set -s extended-keys on
set -g allow-passthrough on
set -g set-clipboard on
set -g focus-events on
set -g window-size latest
setw -g aggressive-resize on
# A dead pane must stay so the app can show \"exited\" and resume it; set globally so there is no window
# between creating the pane and flagging it.
setw -g remain-on-exit on
"
    .to_string()
}

/// Lets OSC 8 links (Claude shows a Markdown link as its label only, the path rides in the link) reach the app's
/// terminal. `conf_text` covers a new server; a server started by an older BC Agents gets it here, before the window
/// attaches, since tmux reads a client's features only when it attaches.
pub fn ensure_links(tmux: &Tmux) -> Res<()> {
    if tmux.run(["show", "-s", "terminal-features"])?.contains("hyperlinks") {
        return Ok(());
    }
    tmux.run(["set", "-as", "terminal-features", ",*:hyperlinks"]).map(|_| ())
}

/// `new-session` arguments; prints `<pane_id> <window_id>`.
pub fn new_session_args(agent_name: &str, cwd: &str, launch: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "new-session", "-d", "-P", "-F", "#{pane_id} #{window_id}", "-s", &session_name(agent_name), "-c", cwd, "-e",
        &format!("BCA_ID={agent_name}"), "-x", NEW_COLS, "-y", NEW_ROWS,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.extend(path_env());
    args.push(launch.to_string());
    args
}

/// `-e PATH=…`: the PATH the app found the agents in (see `clis`), so a CLI installed through nvm, volta and the
/// like starts too. Empty before the app sets one: the tmux server's own PATH is used.
fn path_env() -> Vec<String> {
    crate::clis::agent_path().map(|path| vec!["-e".to_string(), format!("PATH={path}")]).unwrap_or_default()
}

fn write_conf(cfg: &Config) -> Res<()> {
    std::fs::create_dir_all(&cfg.home).map_err(|e| format!("create {} failed: {e}", cfg.home.display()))?;
    // Whole or not at all: a tmux server another launch is starting at this moment may be reading it.
    write_atomic(&cfg.home.join("tmux.conf"), &conf_text())
}

/// Starts the session (and the tmux server if it is not running) and records pane/window ids on the agent file.
/// The agent file must exist before the process starts: its first hook has to find it.
fn start_session(cfg: &Config, record: &Agent, launch: &str) -> Res<()> {
    write_conf(cfg)?;
    let tmux = Tmux::from_env();
    // See `Tmux::start_lock`. Held over new-session, which returns once the session exists.
    let _starting = tmux.start_lock()?;
    start_session_locked(&tmux, record, launch)
}

/// `start_session` for a caller already holding `Tmux::start_lock` (Resume holds it from its decision on).
fn start_session_locked(tmux: &Tmux, record: &Agent, launch: &str) -> Res<()> {
    tmux.forget_lost_panes(Some(&record.name))?;
    let mut cmd = tmux.server_command();
    cmd.args(crate::tmux::adapt_args(new_session_args(&record.name, &record.cwd, launch)));
    let created = run_command(cmd)?;
    let _ = tmux.run(["set-option", "-g", APP_MARK, "1"]);
    let (pane, window) = created.split_once(' ').ok_or_else(|| format!("unexpected new-session output: {created:?}"))?;
    // Re-read under the lock so a hook that already fired, or fires now, is not overwritten.
    let _lock = agent::lock()?;
    let current = agent::load(&record.name)?.unwrap_or_else(|| record.clone());
    agent::save(&Agent { pane_id: Some(pane.to_string()), window_id: Some(window.to_string()), ..current })
}


/// The shared library writes the agent's hooks file. Claude's gets the app's `statusLine` too (APP-SPEC-B3), in the
/// same single write: a Claude starting meanwhile reads the file with both or with the previous version, never the
/// hooks without the status line.
fn write_settings(cfg: &Config, kind: Kind) -> Res<String> {
    if kind != Kind::Claude {
        return write_claude_hooks(kind, &cfg.bca_bin);
    }
    let path = crate::commands::agent_hook_path(kind);
    let mut settings = crate::launch::claude_hooks_json(&cfg.bca_bin);
    statusline::install(cfg, &mut settings)?;
    let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    write_atomic(&path, &text)?;
    Ok(path.to_string_lossy().to_string())
}

/// `kind` is `claude`, `codex`, or any other program name. Returns the agent's name.
/// A model or effort picked in the new-agent popover goes into a shell command (quoted), but only ids like
/// `claude-opus-5-5`, `gpt-6.1-sol` or `high` are expected.
fn check_pick(what: &str, value: Option<&str>) -> Res<()> {
    match value {
        // '/' for Kimi's, opencode's and Pi's ids (`kimi-code/k3`, `openrouter/x:free`);
        // '[' ']' for Claude's long-context ids (`opus[1m]`), which its own model list offers.
        Some(v) if v.is_empty() || !v.chars().all(|c| c.is_ascii_alphanumeric() || "._-/:[]".contains(c)) => {
            Err(format!("{what} {v:?} is not a model id"))
        }
        _ => Ok(()),
    }
}

/// Every agent name the app's task list (`<home>/tasks.json`) mentions; empty when there is none or it is unreadable.
fn names_in_tasks(home: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(home.join("tasks.json")) else { return Vec::new() };
    let Ok(file) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    file["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|t| t["agents"].as_array().into_iter().flatten())
        .filter_map(|a| a.as_str().map(str::to_string))
        .collect()
}

pub fn create_agent(cfg: &Config, command: &str, cwd: &str, model: Option<&str>, effort: Option<&str>) -> Res<String> {
    create_agent_with(cfg, command, cwd, model, effort, &[])
}

/// `create_agent` for the app's pickers: only an agent the app offers (`agents_spec::offered_with`), resolved from the
/// same read of agents.json it was checked against, so it runs the chosen entry or reports that the entry is gone.
pub fn create_offered_agent(cfg: &Config, kind: &str, cwd: &str, model: Option<&str>, effort: Option<&str>) -> Res<String> {
    create_offered_agent_placed(cfg, kind, cwd, model, effort, &Place::Here)
}

/// `create_offered_agent` working where `place` says: in `cwd`, or in a worktree of its own (`branch::place`).
pub fn create_offered_agent_placed(cfg: &Config, kind: &str, cwd: &str, model: Option<&str>, effort: Option<&str>, place: &Place) -> Res<String> {
    let users = crate::agents_spec::offered_snapshot(kind)?;
    create_agent_in(cfg, kind, cwd, model, effort, &[], Some(&users), place, None)
}

/// What an automation or a custom bot sets for the conversations it starts, kept beside the agent's record
/// (`<home>/automations/agents/<name>.json`) so a resume starts it the same way. It also tags the conversation with
/// the automation and the bot that started it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Overrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// The agent's permission flags instead of the app's setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<crate::launch::Permissions>,
    /// Exactly these of BC Agents' MCP servers (`mcp.json`) instead of the project's; `None` keeps the project's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Vec<String>>,
    /// A memory bank of its own (`bot-<name>`) instead of the project's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bank: Option<String>,
}

fn overrides_path(home: &Path, name: &str) -> PathBuf {
    home.join("automations").join("agents").join(format!("{name}.json"))
}

/// The overrides conversation `name` was started with; `None` for one started by hand.
pub fn overrides(home: &Path, name: &str) -> Option<Overrides> {
    if !agent::is_safe_name(name) {
        return None;
    }
    std::fs::read_to_string(overrides_path(home, name)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn save_overrides(home: &Path, name: &str, overrides: &Overrides) -> Res<()> {
    let path = overrides_path(home, name);
    std::fs::create_dir_all(path.parent().unwrap_or(home)).map_err(|e| e.to_string())?;
    write_atomic(&path, &serde_json::to_string_pretty(overrides).map_err(|e| e.to_string())?)
}

/// The MCP servers and the permission flags a launch of `record` uses: its overrides, else the project's servers
/// (`mcp::for_dir`) and the app's setting.
fn launch_choices(home: &Path, record: &Agent) -> (Option<Servers>, crate::launch::Permissions) {
    let Some(o) = overrides(home, &record.name) else { return (crate::mcp::for_dir(&record.cwd), crate::launch::permissions()) };
    let servers = match &o.mcp {
        Some(names) => crate::mcp::chosen(&record.cwd, names, o.memory_bank.as_deref()),
        None => crate::mcp::for_dir(&record.cwd),
    };
    (servers, o.permissions.unwrap_or_else(crate::launch::permissions))
}

/// `create_offered_agent_placed` for an automation or a custom bot: started with `overrides`, which are kept for
/// its resumes.
pub fn create_tagged_agent(cfg: &Config, kind: &str, cwd: &str, model: Option<&str>, effort: Option<&str>, place: &Place, overrides: &Overrides) -> Res<String> {
    let users = crate::agents_spec::offered_snapshot(kind)?;
    create_agent_in(cfg, kind, cwd, model, effort, &[], Some(&users), place, Some(overrides))
}

/// `create_agent`, with `extra` words passed on to the agent after the model flags (`bca new … -- <extra>`).
pub fn create_agent_with(cfg: &Config, command: &str, cwd: &str, model: Option<&str>, effort: Option<&str>, extra: &[String]) -> Res<String> {
    create_agent_placed(cfg, command, cwd, model, effort, extra, &Place::Here)
}

/// `create_agent_with` working where `place` says.
#[allow(clippy::too_many_arguments)]
pub fn create_agent_placed(cfg: &Config, command: &str, cwd: &str, model: Option<&str>, effort: Option<&str>, extra: &[String], place: &Place) -> Res<String> {
    create_agent_in(cfg, command, cwd, model, effort, extra, None, place, None)
}

/// Moves a just reserved `record` into its own worktree when `place` asks for one and its folder is in a Git
/// repository; the record is saved with the new folder. On an error the reservation is released.
pub fn place_record(record: &mut Agent, place: &Place) -> Res<Option<crate::branch::Placed>> {
    let Place::Worktree { task } = place else { return Ok(None) };
    let placed = crate::branch::place(Path::new(&record.cwd), task.as_deref(), &record.name).and_then(|placed| {
        let Some(placed) = placed else { return Ok(None) };
        let moved = Agent { cwd: placed.cwd.to_string_lossy().into_owned(), ..record.clone() };
        match agent::save(&moved) {
            Ok(()) => Ok(Some((placed, moved))),
            Err(e) => {
                crate::branch::unplace(&placed);
                Err(e)
            }
        }
    });
    match placed {
        Ok(Some((placed, moved))) => {
            *record = moved;
            Ok(Some(placed))
        }
        Ok(None) => Ok(None),
        Err(e) => {
            agent::release(record)?;
            Err(e)
        }
    }
}

/// For [`Place::Isolated`]: checks Docker and the agent image, makes the agent's clone (`sandbox::place`) and saves
/// the record with the clone as its folder. `Ok(None)` for any other place. On an error the reservation is released.
fn isolate_record(cfg: &Config, record: &mut Agent, place: &Place) -> Res<Option<crate::sandbox::Placement>> {
    let Place::Isolated { task } = place else { return Ok(None) };
    let made = (|| {
        if !crate::sandbox::supports(record.kind) {
            return Err(format!("{} cannot run in Isolated mode yet; Claude Code, Codex, a terminal and plain commands in the image can.", record.kind.as_str()));
        }
        let docker = crate::sandbox::docker_state();
        if let Some(problem) = docker.problem {
            return Err(problem);
        }
        let image = crate::sandbox::image();
        if crate::sandbox::image_present(&image).is_none() {
            return Err(format!("The agent image {image} is not built yet. Build it in the Setup Checklist (Agent image) or with bca sandbox image build."));
        }
        let p = crate::sandbox::place(&cfg.home, Path::new(&record.cwd), task.as_deref(), &record.name)?
            .ok_or_else(|| format!("Isolated mode needs a Git project with at least one commit; {} is not one.", record.cwd))?;
        let moved = Agent { cwd: p.host_cwd().to_string_lossy().into_owned(), ..record.clone() };
        if let Err(e) = agent::save(&moved) {
            let _ = crate::sandbox::remove_clone(&cfg.home, &p);
            return Err(e);
        }
        *record = moved;
        Ok(p)
    })();
    match made {
        Ok(p) => Ok(Some(p)),
        Err(e) => {
            agent::release(record)?;
            Err(e)
        }
    }
}

/// An isolated agent's launch line: `build` makes the command inside the container (given the MCP servers it can
/// use there), which [`crate::sandbox::wrap`] puts in `docker run`. A shell (`terminal`) is the image's bash.
fn isolated_launch(
    cfg: &Config,
    p: &crate::sandbox::Placement,
    record: &Agent,
    memory: Option<&Servers>,
    build: impl FnOnce(Option<&Servers>) -> String,
) -> Res<String> {
    let (memory, skipped) = crate::sandbox::container_servers(memory);
    if !skipped.is_empty() {
        eprintln!("bca: {} runs isolated without these MCP servers (stdio or with headers): {}", record.name, skipped.join(", "));
    }
    let inner = if record.command == "terminal" { "exec bash -l".to_string() } else { build(memory.as_ref()) };
    crate::sandbox::wrap(&cfg.home, p, &inner)
}

#[allow(clippy::too_many_arguments)]
fn create_agent_in(
    cfg: &Config,
    command: &str,
    cwd: &str,
    model: Option<&str>,
    effort: Option<&str>,
    extra: &[String],
    users: Option<&[crate::user_agents::UserAgent]>,
    place: &Place,
    overrides: Option<&Overrides>,
) -> Res<String> {
    check_pick("model", model)?;
    check_pick("effort", effort)?;
    let dir = Path::new(cwd).canonical().map_err(|e| format!("directory {cwd} unusable: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let kind = Kind::of_command(command);
    let now = now_secs();
    // A task may still list an agent whose record is gone; reusing that name would put the new agent in two tasks.
    let (mut record, _launch) = agent::reserve(&names_in_tasks(&cfg.home), command, &dir, |name| Agent {
        name,
        kind,
        command: command.to_string(),
        cwd: dir.to_string_lossy().to_string(),
        created_at: now,
        status: Status::Starting,
        status_since: now,
        window_id: None,
        pane_id: None,
        session_id: None,
        last_message: None, waiting_for: None, approval: None,
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        label: (command == "terminal").then(|| "Terminal".to_string()), prompted: Some(false), turn_done: false, rev: 0,
    })?;
    let isolated = isolate_record(cfg, &mut record, place)?;
    let placed = if isolated.is_some() { None } else { place_record(&mut record, place)? };
    let name = record.name.clone();
    let tagged = overrides.map_or(Ok(()), |o| save_overrides(&cfg.home, &name, o));
    let started = tagged.and_then(|()| {
        let mut flags = model_flags(kind, model, effort);
        flags.extend(extra.iter().cloned());
        let (memory, perms) = launch_choices(&cfg.home, &record);
        let launch = match &isolated {
            Some(p) => isolated_launch(cfg, p, &record, memory.as_ref(), |memory| {
                agent_command_with(kind, command, crate::sandbox::CONTAINER_BCA, crate::sandbox::HOOKS_MOUNT, &flags, perms, users, memory)
            })?,
            None => {
                let settings = write_settings(cfg, kind)?;
                trust_folder(kind, &record.cwd);
                agent_command_with(kind, command, &cfg.bca_bin, &settings, &flags, perms, users, memory.as_ref())
            }
        };
        start_session(cfg, &record, &launch)
    });
    if let Err(e) = started {
        if overrides.is_some() {
            let _ = std::fs::remove_file(overrides_path(&cfg.home, &name));
        }
        agent::release(&record)?;
        if let Some(placed) = &placed {
            crate::branch::unplace(placed);
        }
        if let Some(p) = &isolated {
            let _ = crate::sandbox::remove_clone(&cfg.home, p);
        }
        return Err(e);
    }
    // The project, not the agent's own worktree, is what the person picks again.
    if let Err(e) = record_recent(&dir.to_string_lossy()) {
        eprintln!("bca-app: recent directory not recorded: {e}");
    }
    Ok(name)
}

/// Claude Code asks whether to trust a folder it has not seen before and waits there; BC Agents answers for the
/// folders it starts Claude in (`mcp::trust_claude_folder`). A failure only means that question shows.
fn trust_folder(kind: Kind, cwd: &str) {
    if kind == Kind::Claude
        && let Err(e) = crate::mcp::trust_claude_folder(cwd)
    {
        eprintln!("bca: could not mark {cwd} as trusted for Claude Code: {e}");
    }
}

/// Restarts an exited agent: in place when its dead pane is still there, otherwise in a new session.
pub fn resume_agent(cfg: &Config, name: &str) -> Res<()> {
    restart_agent(cfg, name, false)
}

/// Starts an agent that ended right at its launch again, the way it was meant to start: a conversation with history
/// (`prompted`, or an older record that names its session) is resumed again, as the launch that failed meant to; one
/// that never began starts fresh, and so does an older record with no session id and no reply, where "the latest
/// conversation in this folder" (`--continue`) could be another one.
pub fn retry_agent(cfg: &Config, name: &str) -> Res<()> {
    restart_agent(cfg, name, true)
}

/// The command a relaunch runs for `intent` (`Agent::launch_intent`); the app's and the workbench's relaunches share it.
pub fn launch_for(intent: &LaunchIntent, record: &Agent, bca: &str, settings: &str, pick: &[String], memory: Option<&Servers>) -> String {
    launch_with(intent, record, bca, settings, pick, memory, crate::launch::permissions())
}

/// `launch_for` with these permission flags.
pub fn launch_with(intent: &LaunchIntent, record: &Agent, bca: &str, settings: &str, pick: &[String], memory: Option<&Servers>, perms: crate::launch::Permissions) -> String {
    match intent {
        LaunchIntent::Fresh => agent_command_with(record.kind, &record.command, bca, settings, pick, perms, None, memory),
        LaunchIntent::ResumeById(id) => resume_command(record.kind, &record.command, bca, settings, Some(id), pick, perms, memory),
        LaunchIntent::ResumeLatest => resume_command(record.kind, &record.command, bca, settings, None, pick, perms, memory),
    }
}

fn restart_agent(cfg: &Config, name: &str, retry: bool) -> Res<()> {
    agent::check_name(name)?;
    agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
    // Decided and carried out as one launch: a create or another Resume of this agent finishes first, and no
    // launch on the socket looks at the panes until this one's pane is recorded (see `agent::Launch`).
    let _launch = agent::Launch::begin(name)?;
    write_conf(cfg)?;
    let tmux = Tmux::from_env();
    let _starting = tmux.start_lock()?;
    // Read now, not before the wait: the launch waited for may have given it a live pane.
    let record = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
    // An unanswered query is not an exited agent: restarting a live one would collide with its session.
    let panes = tmux.known_panes()?;
    // Starting with no pane, while this holds its `Launch`: no launch of it is running, so one died.
    let abandoned = record.pane_id.is_none() && record.status == Status::Starting;
    if !abandoned && record.effective_status(&panes) != Status::Exited {
        return Err(format!("{name} is still running"));
    }
    // Docker is not asked here (opening a conversation resumes it, on the window's thread): if it is not running,
    // the pane shows docker's own error and the launch-failure panel offers a retry.
    let isolated = crate::sandbox::load(&cfg.home, name);
    let settings = if isolated.is_some() { crate::sandbox::HOOKS_MOUNT.to_string() } else { write_settings(cfg, record.kind)? };
    if isolated.is_none() {
        trust_folder(record.kind, &record.cwd);
    }
    let (memory, perms) = launch_choices(&cfg.home, &record);
    // Decided and written on the record as it is now, under the lock every hook takes: a hook that finished while
    // tmux was asked (a prompt, the id of its conversation) is part of the decision and is kept, never overwritten
    // by the copy read before.
    let (fresh, launch, before, written) = {
        let _lock = agent::lock()?;
        let current = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
        let pick = model_flags(current.kind, current.model.as_deref(), current.effort.as_deref());
        // What it opens: a new conversation, that one, or the folder's latest.
        let intent = current.launch_intent(retry);
        let fresh = intent == LaunchIntent::Fresh;
        let launch = match &isolated {
            Some(p) => isolated_launch(cfg, p, &current, memory.as_ref(), |memory| {
                launch_with(&intent, &current, crate::sandbox::CONTAINER_BCA, &settings, &pick, memory, perms)
            })?,
            None => launch_with(&intent, &current, &cfg.bca_bin, &settings, &pick, memory.as_ref(), perms),
        };
        // Reattaching a saved Codex conversation need not emit SessionStart, and does not submit a turn.
        // Write before launch so a prompt/tool hook during startup can still replace this idle state.
        let status = if current.kind == Kind::Codex && matches!(intent, LaunchIntent::ResumeById(_)) { Status::Idle } else { Status::Starting };
        let written = current.relaunching(status, fresh);
        agent::save(&written)?;
        (fresh, launch, current, written)
    };
    let live_pane = written.pane_id.clone().filter(|p| panes.contains_key(p));
    let launched = match &live_pane {
        Some(pane) => {
            // A retry or a fresh start begins from a blank pane, so the next failure is read from its own output only.
            if fresh || retry {
                let _ = tmux.run(["send-keys", "-R", "-t", pane.as_str()]);
                let _ = tmux.run(["clear-history", "-t", pane.as_str()]);
            }
            let id = format!("BCA_ID={name}");
            let mut args: Vec<String> =
                ["respawn-pane", "-k", "-t", pane.as_str(), "-c", written.cwd.as_str(), "-e", id.as_str()].map(String::from).to_vec();
            args.extend(path_env());
            args.push(launch.clone());
            tmux.run(args).map(|_| ())
        }
        None => start_session_locked(&tmux, &written, &launch),
    };
    if launched.is_err() {
        // Nothing was started: say so, and keep only a pane that is really there to restart in. Written on the
        // record as it is now, reconciled field by field (`Agent::after_failed_relaunch`): a hook's newer id and any
        // turn stay, otherwise the conversation it would have replaced is still the one on record.
        let _lock = agent::lock()?;
        if let Some(current) = agent::load(name)? {
            let window_id = live_pane.as_ref().and(current.window_id.clone());
            let kept = current.after_failed_relaunch(&before, &written);
            agent::save(&Agent { status: Status::Exited, status_since: now_secs(), pane_id: live_pane, window_id, ..kept })?;
        }
    }
    launched
}

/// Keep the record until the conversation ends. A live workbench pane must be reclaimed before its session can
/// be ended. An exited workbench pane has no process left to identify, so Close dismisses only the record.
pub fn kill_agent(name: &str) -> Res<()> {
    agent::check_name(name)?;
    let record = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
    let _launch = agent::Launch::begin(&record.name)?;
    let tmux = Tmux::from_env();
    let _starting = tmux.start_lock()?;
    let record = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
    if let Some(pane) = &record.pane_id
        && let Some(info) = tmux.known_panes()?.get(pane)
    {
        let exited_workbench = info.dead
            && tmux.run(["display-message", "-p", "-t", pane, "#{pane_dead} #{session_name}"])?
                == format!("1 {}", crate::tmux::SESSION);
        if !exited_workbench {
            end_conversation_pane(&tmux, &record, pane)?;
        }
    }
    // A hook that is already saving finishes first. Later hooks see that the record is gone.
    let _lock = agent::lock()?;
    agent::remove(name)
}

/// Whether `record`'s conversation can be ended now and picked up again later: a relaunch would reopen exactly that
/// conversation by its recorded id (`LaunchIntent::ResumeById`), and its agent type resumes by id. One that would
/// reopen "the latest conversation in this folder" (`--continue`, `--last`) could come back as another, so it is
/// never offered for closing.
pub fn resumable_later(record: &Agent) -> bool {
    matches!(record.launch_intent(false), LaunchIntent::ResumeById(_))
        && crate::agents_spec::of_kind(record.kind).is_some_and(|spec| !spec.resume_by_id.is_empty())
}

/// A conversation as the user saw it when they confirmed closing it to free memory. It is closed only while its
/// record is still exactly this revision of this saved conversation: any save since (a hook, a new pane) changes
/// `rev`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Seen {
    pub name: String,
    pub session_id: String,
    pub rev: u64,
}

/// `record` as offered for closing to free memory, or `None` when it is not a candidate: its last report is its own
/// finished turn (`Agent::turn_done`, which a question still open, an approval and records from before it lack), it
/// waits on a reply in a live pane, and it reopens exactly by its id (`resumable_later`). Working conversations and
/// ones waiting for an approval are never offered.
pub fn idle_offer(record: &Agent, panes: &HashMap<String, agent::PaneInfo>) -> Option<Seen> {
    let session_id = record.named_session()?;
    (record.turn_done && resumable_later(record) && record.effective_status(panes) == Status::NeedsReply)
        .then(|| Seen { name: record.name.clone(), session_id: session_id.to_string(), rev: record.rev })
}

/// The conversations on screen in the app right now, as the window reports them on every tab change
/// (`set_on_screen`). A close stops if its conversation is among them at any step.
static ON_SCREEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Replaces the set of conversations on screen.
pub fn set_on_screen(names: Vec<String>) {
    *ON_SCREEN.lock().unwrap_or_else(|e| e.into_inner()) = names;
}

fn on_screen_error(name: &str) -> String {
    format!("{name} is open on screen; it was left open")
}

/// Why `record` may not be closed now, or `Ok` when it may: still offered (`idle_offer`) as exactly the revision and
/// conversation seen, in the same pane, not on screen, and passing `check` (the app's fresh look for open Codex
/// questions).
fn closable(
    record: &Agent,
    seen: &Seen,
    pane: Option<&str>,
    panes: &HashMap<String, agent::PaneInfo>,
    check: &dyn Fn(&Agent) -> Res<()>,
) -> Res<()> {
    let name = &record.name;
    if !resumable_later(record) || record.named_session() != Some(seen.session_id.as_str()) {
        return Err(format!("{name} has no saved conversation to reopen exactly; it was left open"));
    }
    if record.rev != seen.rev || pane.is_some_and(|p| record.pane_id.as_deref() != Some(p)) {
        return Err(format!("{name} changed since it was offered; it was left open"));
    }
    if !record.turn_done {
        return Err(format!(
            "{name} has no finished turn on record (it may be waiting on an answer to a question); it was left open"
        ));
    }
    if ON_SCREEN.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|n| n == name) {
        return Err(on_screen_error(name));
    }
    let status = record.effective_status(panes);
    if status != Status::NeedsReply {
        return Err(format!("{name} is {}; only conversations waiting on a reply are closed", status.label()));
    }
    check(record)
}

/// The live process in `pane`: `None` when the pane is gone or dead.
fn pane_process(tmux: &Tmux, pane: &str) -> Option<u32> {
    tmux.run(["display-message", "-p", "-t", pane, "#{pane_dead} #{pane_pid}"]).ok()?.trim().strip_prefix("0 ")?.parse().ok()
}

/// Still `pane`'s process, and still the same process (not a later one given its pid).
fn still_target(tmux: &Tmux, pane: &str, target: &crate::platform::ProcessIdentity) -> bool {
    pane_process(tmux, pane) == Some(target.pid) && crate::platform::process_identity(target.pid) == Some(*target)
}

/// Positive evidence that `pane` is `record`'s own before its process is ended: `BCA_ID` in the process's
/// environment (`owns`). Windows shows no other process's environment, but psmux runs one server per session, so
/// there a pane id qualified by the conversation's own session (`tmux::ids`) is its own.
fn owned_for_close(tmux: &Tmux, pane: &str, record: &Agent) -> bool {
    if cfg!(windows) {
        return crate::tmux::session_of(pane) == Some(exact_target(&record.name).as_str());
    }
    owns(tmux, pane, record) == Owner::Yes
}

/// How long `end_agent` waits for an agent to end after each signal.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Ends an idle conversation's agent to free its memory, as if it had quit by itself: its pane stays, dead, its
/// record stays with its session id, so it shows as exited and opening it resumes the same conversation
/// (`resume_agent`, `LaunchIntent::ResumeById`). Only on the user's word, for the conversation as they saw it
/// (`Seen`). `check` is asked again at every step, under the record lock: the app reads open Codex question tools
/// fresh there.
///
/// Before each step of `end_agent` the conversation must still be closable (`closable`: same revision, session and
/// pane, and not on screen). Should it end on its own after reporting something (its SessionEnd), the close stops
/// too: nothing newer than what the user saw is acted on.
pub fn close_idle(seen: &Seen, check: &dyn Fn(&Agent) -> Res<()>) -> Res<()> {
    let name = seen.name.as_str();
    let ending = Ending {
        allowed: &|record, pane, panes| closable(record, seen, pane, panes, check),
        on_screen_stops: true,
        // Written only over the very revision the user saw, in the same conversation and pane; anything saved since
        // (its SessionEnd, or newer activity) stands.
        write_exited: &|current, pane| {
            current.rev == seen.rev
                && current.named_session() == Some(seen.session_id.as_str())
                && current.pane_id.as_deref() == Some(pane)
        },
    };
    if end_agent(name, &ending)? { Ok(()) } else { Err(format!("{name}: no live process to close")) }
}

/// Ends a conversation's agent whatever it is doing, to be picked up later (Suspend Task, Remove Project): the same
/// safe end as `close_idle` (its own pane, positively; the very process first found there; hang-up, then kill), but
/// without the idle-only conditions, and also while it is on screen or mid-turn. Its pane stays, dead, and its record
/// stays with its session id, saved Exited, so opening it resumes it (`resume_agent`); one with no saved session
/// starts as its `LaunchIntent` says. Stops if the conversation moves to another pane meanwhile. `Ok(false)` when
/// there was no live process to end.
pub fn end_resumable(name: &str) -> Res<bool> {
    let ending = Ending {
        allowed: &|record, pane, _| match pane {
            Some(pane) if record.pane_id.as_deref() != Some(pane) => Err(format!("{name} moved to another pane; it was left running")),
            _ => Ok(()),
        },
        on_screen_stops: false,
        write_exited: &|current, pane| current.pane_id.as_deref() == Some(pane),
    };
    end_agent(name, &ending)
}

/// What `end_agent` checks before each step and after.
struct Ending<'a> {
    /// Why the conversation may not be ended now, from its record as it is (the pane once one was found, and tmux's
    /// panes); `Ok` when it may.
    allowed: &'a dyn Fn(&Agent, Option<&str>, &HashMap<String, agent::PaneInfo>) -> Res<()>,
    /// The conversation coming on screen stops the end (a close to free memory; not a suspend the user asked for).
    on_screen_stops: bool,
    /// Whether the record as it is once the process ended may be saved Exited, given the pane it was in.
    write_exited: &'a dyn Fn(&Agent, &str) -> bool,
}

/// Ends conversation `name`'s agent process, leaving its pane (dead) and its record. `Ok(false)` when it has no pane
/// or no live process in it, with nothing changed.
///
/// The pane's process is hung up (`platform::end_process`), and killed if it is still there after `CLOSE_WAIT`.
/// Before each step, under the record lock the hooks write under, the conversation must still be `allowed` and the
/// pane must still hold the very process first found there; anything else stops the end.
fn end_agent(name: &str, ending: &Ending) -> Res<bool> {
    agent::check_name(name)?;
    let _launch = agent::Launch::begin(name)?;
    let tmux = Tmux::from_env();
    let _starting = tmux.start_lock()?;
    let record = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
    (ending.allowed)(&record, None, &tmux.known_panes()?)?;
    let Some(pane) = record.pane_id.clone() else { return Ok(false) };
    if agent::list().0.iter().any(|other| other.name != record.name && other.pane_id.as_deref() == Some(pane.as_str())) {
        return Err(format!("{name}: another conversation refers to pane {pane}; nothing was closed"));
    }
    let Some(target) = pane_process(&tmux, &pane).and_then(crate::platform::process_identity) else { return Ok(false) };
    if !owned_for_close(&tmux, &pane, &record) || !still_target(&tmux, &pane, &target) {
        return Err(format!("{name}: pane {pane} is not confirmed as its own; nothing was closed"));
    }
    let ended = || crate::platform::process_identity(target.pid) != Some(target);
    for force in [false, true] {
        {
            let _lock = agent::lock()?;
            if ended() {
                break;
            }
            let now = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
            (ending.allowed)(&now, Some(&pane), &tmux.known_panes()?)?;
            if !still_target(&tmux, &pane, &target) {
                return Err(format!("{name}: pane {pane} has another process now; nothing more was signalled"));
            }
            // Last, after the transcript scan and the process probe, and held while the signal goes out: a report
            // of what is on screen that arrives meanwhile either lands before this look or waits until after.
            let screen = ON_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
            if ending.on_screen_stops && screen.iter().any(|n| n == name) {
                return Err(on_screen_error(name));
            }
            crate::platform::end_process(&target, force);
            drop(screen);
        }
        let end = std::time::Instant::now() + CLOSE_WAIT;
        while !ended() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if ended() {
            break;
        }
    }
    if !ended() {
        return Err(format!("{name} did not end; it was left as it was"));
    }
    // The docker client ended; its container would carry on without it.
    if crate::sandbox::is_isolated(name) {
        crate::sandbox::stop_container_later(name);
    }
    // tmux marks the pane dead once it has reaped the process; until then a saved Exited would read as running.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while pane_process(&tmux, &pane).is_some() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _lock = agent::lock()?;
    let current = agent::load(name)?.ok_or_else(|| format!("no agent named {name}"))?;
    if (ending.write_exited)(&current, &pane) {
        agent::save(&Agent { status: Status::Exited, status_since: now_secs(), turn_done: false, ..current })?;
    }
    Ok(true)
}

/// End a pane under the socket lock. Older records can point to the same pane, even when their names normalize
/// to the same tmux session name. Check the record claim before relying on the session name.
fn end_conversation_pane(tmux: &Tmux, record: &Agent, pane: &str) -> Res<()> {
    let name = &record.name;
    if agent::list().0.iter().any(|other| other.name != *name && other.pane_id.as_deref() == Some(pane)) {
        return Err(format!("{name}: multiple conversations refer to pane {pane}; cannot close it safely"));
    }
    reclaim_locked(tmux, record)?;
    let own = session_name(name);
    if !plain_name(name) {
        return Err(format!("{name} is not a name BC Agents makes; nothing was closed"));
    }
    // tmux checks that the pane is still in the intended session when it ends the session.
    let holds = format!("#{{==:#{{session_name}},{own}}}");
    let ended = tmux.run(["if-shell", "-F", "-t", pane, &holds, &format!("kill-session -t ={own}"), ""]);
    if crate::sandbox::is_isolated(name) {
        crate::sandbox::stop_container_later(name);
    }
    match ended {
        _ if !tmux.known_panes()?.contains_key(pane) => Ok(()),
        Ok(_) => Err(format!("{name}'s pane is not in its own session; nothing was closed")),
        Err(e) => Err(e),
    }
}

/// Shift+Enter in the CSI u form, which Claude Code and Codex both read as "new line".
const SHIFT_ENTER: &str = "\x1b[13;2u";

/// Written straight into the agent's pane. Sent through the attached terminal instead, tmux parses it as a key and,
/// for programs that did not ask for extended keys (Codex), turns it into a plain Enter, which submits.
pub fn send_shift_enter(name: &str) -> Res<()> {
    let tmux = Tmux::from_env();
    let pane = own_pane(&tmux, name)?;
    tmux.run(["send-keys", "-t", &pane, "-l", SHIFT_ENTER]).map(|_| ())
}

/// The pane of the conversation `name`, once its session (`exact_target`) is seen to hold that pane. Keys go to that
/// pane only: two names can share a session name (`claude-my.proj` and `claude-my_proj`, from before `make_name`
/// kept them apart), and then the session found by name may be the other conversation's.
fn own_pane(tmux: &Tmux, name: &str) -> Res<String> {
    let record = agent::load(name)?.ok_or_else(|| format!("No conversation named {name}"))?;
    let pane = record.pane_id.ok_or_else(|| format!("{name} has no pane"))?;
    let target = format!("{}:", exact_target(name));
    let active = tmux.run(["display-message", "-p", "-t", &target, "#{pane_id}"]).unwrap_or_default();
    if active.trim() != pane {
        return Err(format!("{name}'s session does not hold its own pane; no keys were sent"));
    }
    Ok(pane)
}

/// Leaves tmux's scroll mode, if the pane is in it. A wheel turn over a program that does not take the mouse
/// (CodeBuddy) starts that mode, and then Enter and the arrows move tmux's cursor instead of reaching the program.
/// The inner command names the pane too: left bare it goes to whichever session tmux thinks is current, which with
/// several agents open is another one, and that one answers "not in a mode".
pub fn leave_scroll(name: &str) -> Res<()> {
    let tmux = Tmux::from_env();
    let pane = own_pane(&tmux, name)?;
    tmux.run(["if-shell", "-F", "-t", &pane, "#{pane_in_mode}", &cancel_scroll(&pane)]).map(|_| ())
}

/// The inner command is parsed by tmux again, so the target goes in a tmux double-quoted string: a `'` in it can't end it.
fn cancel_scroll(target: &str) -> String {
    format!("send-keys -t {} -X cancel", crate::launch::tmux_dq(target))
}

pub fn reveal(cwd: &str) -> Res<()> {
    crate::platform::reveal(cwd).map_err(Into::into)
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;

    #[test]
    fn cancel_scroll_quotes_the_target() {
        assert_eq!(cancel_scroll("=claude-a:"), "send-keys -t \"=claude-a:\" -X cancel");
        assert_eq!(cancel_scroll("=a'b \"c\" $d; e:"), "send-keys -t \"=a'b \\\"c\\\" \\$d; e:\" -X cancel");
    }

    #[test]
    fn only_the_workbench_sidebar_counts_as_one() {
        assert!(workbench_sidebar("\"'/Users/me/.cargo/bin/bca' sidebar\""));
        assert!(workbench_sidebar("'/Applications/BC Agents.app/Contents/Resources/bin/bca' sidebar"));
        assert!(!workbench_sidebar("\"tail -f sidebar-notes.txt\""));
        assert!(!workbench_sidebar("\"sh -c 'sleep 603' notes sidebar\""));
        assert!(!workbench_sidebar("\"'/usr/bin/vim' sidebar\""));
        assert!(!workbench_sidebar(""));
    }

    #[test]
    fn model_picks_allow_claude_long_context_ids_but_not_shell_text() {
        assert!(check_pick("model", Some("opus[1m]")).is_ok());
        assert!(check_pick("model", Some("kimi-code/k3")).is_ok());
        assert!(check_pick("model", Some("opus; rm -rf ~")).is_err());
        assert!(check_pick("model", Some("")).is_err());
    }

    #[test]
    fn names_a_task_still_lists_count_as_taken() {
        let home = std::env::temp_dir().join(format!("bca-names-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert!(names_in_tasks(&home).is_empty());
        std::fs::write(home.join("tasks.json"), r#"{"tasks":[{"agents":["claude-w-10"]},{"agents":["codex-w","claude-w-10"]},{}]}"#).unwrap();
        assert_eq!(names_in_tasks(&home), ["claude-w-10", "codex-w", "claude-w-10"]);
        let mut taken = names_in_tasks(&home);
        taken.push("claude-w".into());
        assert_eq!(crate::agent::make_name("claude", Path::new("/x/w"), &taken), "claude-w-2");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn record_reads_bound_size_and_finish_when_a_path_is_a_pipe() {
        use std::fs;
        use std::os::unix::fs::{FileTypeExt, symlink};
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("bca-bounded-record-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let regular = dir.join("regular");
        fs::write(&regular, b"1234").unwrap();
        let link = dir.join("link");
        symlink(&regular, &link).unwrap();
        assert_eq!(read_bounded_record(&link, 4, "too large").unwrap(), b"1234");
        assert_eq!(read_optional_text(&link).unwrap().as_deref(), Some("1234"));
        assert_eq!(read_bounded_record(&regular, 3, "too large").unwrap_err().to_string(), "too large");
        let pipe = dir.join("pipe");
        assert!(crate::platform::command("mkfifo").arg(&pipe).status().unwrap().success());
        let (done, result) = mpsc::channel();
        let target = pipe.clone();
        std::thread::spawn(move || { let _ = done.send((read_bounded_record(&target, 4, "too large"), read_optional_text(&target))); });
        let (record, text) = result.recv_timeout(Duration::from_secs(2)).expect("state read waited for a pipe writer");
        assert_eq!(record.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(text.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert!(fs::metadata(&pipe).unwrap().file_type().is_fifo());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_private_save_is_owner_only_even_over_a_readable_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bca-private-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic_private(&path, "new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((mode, text.as_str()), (0o600, "new"));
    }

    #[test]
    fn overlapping_saves_publish_whole_versions_to_the_requested_files() {
        use std::{fs, sync::Barrier, thread};
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("bca-overlapping-writes-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let shared = dir.join("shared.json");
        fs::write(&shared, "before").unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o600)).unwrap();
        let versions: Vec<_> = (0..12).map(|n| format!("record {n:02}\n").repeat(24 * 1024)).collect();
        let barrier = Barrier::new(versions.len());
        let results = thread::scope(|scope| {
            let jobs: Vec<_> = versions.iter().enumerate().map(|(n, version)| {
                let distinct = dir.join(format!("state.{n}"));
                let (barrier, shared) = (&barrier, &shared);
                scope.spawn(move || {
                    barrier.wait();
                    let first = write_atomic(&distinct, version);
                    barrier.wait();
                    let second = write_atomic(shared, version);
                    (first, second)
                })
            }).collect();
            jobs.into_iter().map(|job| job.join().unwrap()).collect::<Vec<_>>()
        });
        let shared_contents = fs::read_to_string(&shared).unwrap();
        let permissions = fs::metadata(&shared).unwrap().permissions().mode() & 0o777;
        let individual: Vec<_> = (0..versions.len()).map(|n| fs::read_to_string(dir.join(format!("state.{n}"))).ok()).collect();
        let failed_dest = dir.join("existing-directory");
        fs::create_dir(&failed_dest).unwrap();
        assert!(write_atomic(&failed_dest, "incomplete").is_err());
        let remaining = fs::read_dir(&dir).unwrap().count();
        fs::remove_dir_all(&dir).unwrap();
        assert!(results.iter().all(|(a, b)| a.is_ok() && b.is_ok()), "{results:?}");
        assert!(versions.contains(&shared_contents));
        assert_eq!(permissions, 0o600);
        assert!(individual.iter().zip(&versions).all(|(saved, expected)| saved.as_ref() == Some(expected)));
        assert_eq!(remaining, versions.len() + 2);
    }

    #[test]
    fn session_name_follows_tmux_renaming_of_dots_and_colons() {
        assert_eq!(session_name("claude-proj"), "claude-proj");
        assert_eq!(session_name("claude-my.proj"), "claude-my_proj");
        assert_eq!(exact_target("codex-a.b"), "=codex-a_b");
    }

    #[test]
    fn new_session_args_pass_cwd_id_and_launch_verbatim() {
        let got = new_session_args("codex-a.b", "/tmp/中文 目录", "'codex' -c 'x'");
        let want = [
            "new-session", "-d", "-P", "-F", "#{pane_id} #{window_id}", "-s", "codex-a_b", "-c", "/tmp/中文 目录", "-e",
            "BCA_ID=codex-a.b", "-x", "120", "-y", "40", "'codex' -c 'x'",
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn conf_has_the_required_options_and_no_status_bar_or_sidebar() {
        let conf = conf_text();
        for line in [
            "set -g mouse on",
            "set -g status off",
            "set -s escape-time 10",
            "set -g history-limit 50000",
            "set -g default-terminal \"tmux-256color\"",
            "set -as terminal-features \",*:RGB\"",
            "set -as terminal-features \",*:extkeys\"",
            "set -as terminal-features \",*:hyperlinks\"",
            "set -s extended-keys on",
            "set -g allow-passthrough on",
            "set -g set-clipboard on",
            "set -g focus-events on",
            "set -g window-size latest",
            "setw -g aggressive-resize on",
            "setw -g remain-on-exit on",
        ] {
            assert!(conf.lines().any(|l| l == line), "missing: {line}");
        }
        assert!(!conf.contains("sidebar") && !conf.contains("status-right"));
    }
}
