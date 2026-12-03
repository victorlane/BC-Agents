//! Talking to tmux: its own socket, its own config, starting the server, querying panes.

use crate::platform::Canonical;
use crate::agent::{self, Agent, PaneInfo, Res, now_secs, bca_home};
use crate::launch::{sh_quote, tmux_dq};
use crate::status::Status;
use crate::tabs::{window_status_current_format, window_status_format};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SESSION: &str = "bca";
pub const SIDEBAR_WIDTH: &str = "32";

/// The scope flag for BC Agents' own per-pane options (`@bca_status`…). psmux, the tmux of Windows, has no pane-scoped
/// user options; there each agent's pane is alone in its window, so the window carries them and `#{@bca_…}` in a
/// pane's format still reads them.
pub const USER_PANE_SCOPE: &str = if cfg!(windows) { "-w" } else { "-p" };

#[derive(Default)]
pub struct PaneSnapshot {
    pub panes: HashMap<String, PaneInfo>,
    pub titles: HashMap<String, String>,
    /// Each pane's process, the root of what it takes in memory (`memory::Procs::usage`).
    pub pids: HashMap<String, i32>,
}

#[derive(Clone, Debug)]
pub struct Tmux {
    bin: PathBuf,
    pub socket: String,
    conf: PathBuf,
}

/// Which tmux to run, for the server on `BCA_SOCKET` (default `bca`). See `tmux_bin_for`.
pub fn find_tmux_bin() -> PathBuf {
    let socket = std::env::var("BCA_SOCKET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "bca".to_string());
    tmux_bin_for(&socket)
}

/// Which tmux to run for the server on `socket`: `BCA_TMUX`; else, while that server runs, the tmux BC Agents started
/// it with (a different tmux may not talk to it); else the person's own (Homebrew, /usr/local, PATH); else the one
/// shipped with BC Agents (`bundled_tmux`); else a bare `tmux`.
pub fn tmux_bin_for(socket: &str) -> PathBuf {
    if let Some(p) = std::env::var_os("BCA_TMUX").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let started = fs::read_to_string(started_with_file()).ok().map(|s| PathBuf::from(s.trim()));
    let path = std::env::var("PATH").unwrap_or_default();
    let own = [Path::new("/opt/homebrew/bin/tmux"), Path::new("/usr/local/bin/tmux")];
    choose_tmux(started.filter(|_| socket_path(socket).exists()).as_deref(), &own, &path, bundled_tmux().as_deref())
}

/// See `tmux_bin_for`; `started` is the tmux that started the running server, if any, `own` the usual places of a
/// tmux the person installed.
pub fn choose_tmux(started: Option<&Path>, own: &[&Path], path: &str, bundled: Option<&Path>) -> PathBuf {
    let own = || own.iter().find(|p| is_executable(p)).map(|p| p.to_path_buf());
    // Orca puts a tmux stand-in first on its terminals' PATH; it is not a tmux.
    let on_path = || {
        crate::clis::find_program(&without_orca_bin(path), &["tmux"])
    };
    started
        .filter(|p| is_executable(p))
        .map(Path::to_path_buf)
        .or_else(own)
        .or_else(on_path)
        .or_else(|| bundled.filter(|p| is_executable(p)).map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("tmux"))
}

fn is_executable(path: &Path) -> bool {
    crate::clis::is_executable(path)
}

/// The tmux shipped with BC Agents, next to this executable: `BC Agents.app/Contents/Resources/bin/tmux` (beside the
/// bundled CLI, or found from the app's own `Contents/MacOS`), or the download package's `bin/tmux`; for a CLI
/// installed on its own (`~/.cargo/bin/bca`), an installed BC Agents.app's.
pub fn bundled_tmux() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let app = "Applications/BC Agents.app/Contents/Resources/bin/tmux";
    [dir.join("tmux"), dir.join("../Resources/bin/tmux"), home.join(app), Path::new("/").join(app)]
        .into_iter()
        .find(|p| is_executable(p))
        .map(|p| p.canonical().unwrap_or(p))
}

/// Where tmux keeps the socket for `-L socket`.
pub(crate) fn socket_path(socket: &str) -> PathBuf {
    let dir = std::env::var_os("TMUX_TMPDIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    dir.join(format!("tmux-{}", crate::platform::user_id())).join(socket)
}

/// Names the tmux that started this home's server (written when BC Agents starts it).
fn started_with_file() -> PathBuf {
    bca_home().join("tmux-bin")
}

impl Tmux {
    /// The tmux program this server is driven with (BC Agents' bundled one, when that is the one in use).
    pub fn bin(&self) -> &Path {
        &self.bin
    }

    pub fn from_env() -> Tmux {
        let socket = std::env::var("BCA_SOCKET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "bca".to_string());
        Tmux { bin: tmux_bin_for(&socket), socket, conf: bca_home().join("tmux.conf") }
    }

    fn command(&self) -> Command {
        let mut cmd = crate::platform::command(&self.bin);
        cmd.arg("-L").arg(&self.socket).arg("-f").arg(&self.conf);
        cmd
    }

    /// The command that may start a new server: every window in it inherits this environment, so the parent session's
    /// markers are cleared here (see `server_env_changes`).
    pub fn server_command(&self) -> Command {
        self.record_server_bin();
        let mut cmd = self.command();
        let (removed, path) = server_env_changes(&std::env::vars().collect::<Vec<_>>());
        for key in removed {
            cmd.env_remove(key);
        }
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        // Agents' terminals (the app's xterm.js, and the terminals the workbench is used in) show 24-bit color.
        cmd.env("COLORTERM", "truecolor");
        cmd
    }

    /// Remembers which tmux may start the server (see `tmux_bin_for`); while one runs this is the tmux it was
    /// started with already. A bare name is not worth keeping.
    fn record_server_bin(&self) {
        if self.bin.is_absolute() {
            let _ = fs::write(started_with_file(), self.bin.to_string_lossy().as_bytes());
            // The server, as `bca sign` reaches it from any shell, whatever tmux variables that shell has.
            let dest = bca_home().join(crate::sign::ORIGIN_FILE);
            if let Ok(origin) = serde_json::to_string(&crate::sign::Origin { bin: self.bin.clone(), socket: self.socket.clone(), path: socket_path(&self.socket) })
                && !crate::app_session::read_bounded_record(&dest, 16 * 1024, "tmux origin too large").is_ok_and(|old| old == origin.as_bytes())
            {
                let _ = crate::app_session::write_atomic_private(&dest, &origin);
            }
        }
    }

    /// Runs one tmux command; on success returns stdout without its trailing newline.
    pub fn run<I, S>(&self, args: I) -> Res<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command();
        cmd.args(adapt_args(args));
        run_command(cmd)
    }

    /// Types `text` into `pane` as one bracketed paste through the buffer `buffer`. psmux keeps buffers per session
    /// server, so on Windows the buffer is set in the pane's own session.
    pub fn paste(&self, pane: &str, buffer: &str, text: &str) -> Res<()> {
        let buffer: String = buffer.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let mut set = vec!["set-buffer"];
        if let Some(session) = session_of(pane).filter(|_| cfg!(windows)) {
            set.extend(["-t", session]);
        }
        set.extend(["-b", &buffer, "--", text]);
        self.run(set)?;
        self.run(["paste-buffer", "-p", "-d", "-b", &buffer, "-t", pane]).map(|_| ())
    }

    /// Held by every launch on this socket from its look at the panes (or at whether the server runs) until its
    /// new pane is on its record, or rolled back: the desktop's `start_session` and `bca new` alike. Otherwise a
    /// launch holding a "no server" answer from a moment ago takes a pane another launch just recorded for lost.
    /// The file sits beside tmux's socket, so every BC Agents home using this server shares it. Released on drop or
    /// when the process dies.
    pub fn start_lock(&self) -> Res<fs::File> {
        let socket = socket_path(&self.socket);
        let dir = socket.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/tmp"));
        // tmux makes this folder itself with these permissions, and refuses one others can open.
        crate::platform::create_dir_mode(&dir, 0o700)
            .map_err(|e| format!("create {} failed: {e}", dir.display()))?;
        let path = dir.join(format!("{}.bca-start.lock", self.socket));
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)
            .map_err(|e| format!("open {} failed: {e}", path.display()))?;
        file.lock().map_err(|e| format!("lock {} failed: {e}", path.display()))?;
        Ok(file)
    }

    /// This process runs inside this tmux server (the socket path in `TMUX` ends in `/<socket>`).
    pub fn inside(&self) -> bool {
        let var = std::env::var("TMUX").unwrap_or_default();
        var.split(',').next().is_some_and(|path| path.ends_with(&format!("/{}", self.socket)))
    }

    /// Replaces this process with attach; returns only on failure. Clears `TMUX` so it can open nested in another tmux.
    pub fn exec_attach(&self) -> String {
        // Interactive: the attach client takes over this terminal, so no hidden-console flags (`platform::command`).
        let mut cmd = Command::new(&self.bin);
        cmd.arg("-L").arg(&self.socket).arg("-f").arg(&self.conf);
        let err = crate::platform::exec(cmd.args(["attach", "-t", &format!("={SESSION}")]).env_remove("TMUX"));
        format!("Could not attach tmux: {err}")
    }

    /// All panes; an empty table when the server is not running (every pane counts as gone). A failed query also reads as empty here: use
    /// `known_panes` before acting on a pane's absence (rewriting records, restarting an agent).
    pub fn panes(&self) -> HashMap<String, PaneInfo> {
        self.known_panes().unwrap_or_default()
    }

    /// Every pane, or an error when tmux could not say. Empty only when the query worked and listed none, or tmux
    /// reported that no server runs on this socket: a timeout, a busy server or any other failure is unknown
    /// liveness, not a lost server.
    pub fn known_panes(&self) -> Res<HashMap<String, PaneInfo>> {
        match self.run(["list-panes", "-a", "-F", "#{pane_id} #{pane_dead} #{window_id} #{pane_index}"]) {
            Ok(out) => Ok(parse_panes(&out)),
            Err(e) if reports_no_server(&e) => Ok(HashMap::new()),
            Err(e) => Err(format!("tmux could not list panes: {e}")),
        }
    }

    /// Called under `start_lock` before a command that can start tmux. A new server reuses pane IDs, so clear
    /// records from the old one before any pane exists. An unanswered query must leave those records alone.
    pub(crate) fn forget_lost_panes(&self, starting: Option<&str>) -> Res<()> {
        if !self.known_panes().or_else(|_| self.known_panes())?.is_empty() {
            return Ok(());
        }
        let now = now_secs();
        let _lock = agent::lock()?;
        let (records, _) = agent::list();
        for record in records {
            if Some(record.name.as_str()) == starting {
                continue;
            }
            // Another launch can already have reserved a name while waiting for the socket lock.
            let launching = record.pane_id.is_none() && record.status == Status::Starting && agent::launching(&record.name);
            if !launching && (record.pane_id.is_some() || record.status != Status::Exited) {
                agent::save(&Agent { pane_id: None, window_id: None, status: Status::Exited, status_since: now, ..record })?;
            }
        }
        Ok(())
    }

    /// Read liveness and titles from the same tmux observation when conversations have panes.
    pub fn pane_snapshot(&self, agents: &[Agent]) -> PaneSnapshot {
        if agents.iter().all(|agent| agent.pane_id.is_none()) {
            return PaneSnapshot::default();
        }
        let format = "#{pane_id} #{pane_dead} #{window_id} #{pane_index} #{pane_pid}\t#{pane_title}";
        let out = self.run(["list-panes", "-a", "-F", format]).unwrap_or_default();
        let mut snapshot = parse_snapshot(&out);
        // A pane missing from the list is asked for on its own before it counts as gone: a list that failed or timed
        // out, or (psmux: one server per session) left out a session that was slow to answer, would otherwise mark a
        // running conversation Exited until the next poll, and a Resume offered then fails because it still runs.
        for pane in agents.iter().filter(|a| a.status != crate::status::Status::Exited).filter_map(|a| a.pane_id.as_deref()) {
            if snapshot.panes.contains_key(pane) {
                continue;
            }
            if let Ok(line) = self.run(["display-message", "-p", "-t", pane, format]) {
                let one = parse_snapshot(&line);
                snapshot.panes.extend(one.panes.into_iter().filter(|(id, _)| id == pane));
                snapshot.titles.extend(one.titles.into_iter().filter(|(id, _)| id == pane));
                snapshot.pids.extend(one.pids.into_iter().filter(|(id, _)| id == pane));
            }
        }
        snapshot
    }

    /// Ensure the CLI workbench exists, starting tmux if needed. The caller holds `start_lock`.
    pub fn ensure_session(&self, cwd: &Path, bca: &Path) -> Res<()> {
        let bca_str = bca.to_string_lossy();
        let conf = conf_text(&bca_str, &self.bin.to_string_lossy());
        if self.run(["has-session", "-t", &format!("={SESSION}")]).is_ok() {
            // The server is already running: if an upgrade changed the config, write it and reload, without restarting
            // tmux (the agents keep running)
            if fs::read_to_string(&self.conf).ok().as_deref() != Some(conf.as_str()) {
                fs::write(&self.conf, &conf).map_err(|e| format!("Could not write {}: {e}", self.conf.display()))?;
                self.run(["source-file".to_string(), self.conf.to_string_lossy().to_string()])?;
            }
            return Ok(());
        }
        self.forget_lost_panes(None)?;
        let home = bca_home();
        fs::create_dir_all(&home).map_err(|e| format!("Could not create {}: {e}", home.display()))?;
        fs::write(&self.conf, &conf).map_err(|e| format!("Could not write {}: {e}", self.conf.display()))?;

        let mut cmd = self.server_command();
        cmd.args(["new-session", "-d", "-P", "-F", &ids("#{pane_id}"), "-s", SESSION, "-n", "home", "-c"]).arg(cwd);
        // Created at the current terminal size, so attaching later does not stretch the sidebar proportionally
        if let Ok((w, h)) = crossterm_size() {
            cmd.args(["-x", &w.to_string(), "-y", &h.to_string()]);
        }
        let shell_pane = run_command(cmd)?;
        self.run(["split-window", "-h", "-b", "-l", SIDEBAR_WIDTH, "-t", &shell_pane, &sidebar_command(&bca_str)])?;
        self.run(["select-pane", "-t", &shell_pane])?;
        Ok(())
    }
}

/// The environment to clear before starting the tmux server: every window inherits the server's, so it is cleared
/// once, here. Returns (the variables to remove, the changed PATH; None when PATH needs no change).
///
/// - Started from a Claude Code session, the server carries CLAUDECODE, CLAUDE_CODE_CHILD_SESSION, CLAUDE_PID,
///   CLAUDE_EFFORT and more; a new Claude then stops saving its session records and takes the parent session's
///   settings (tested 11-06). CLAUDE_CONFIG_DIR and CODEX_HOME are the user's own config locations and stay.
/// - Started from an Orca terminal, it carries ORCA_AGENT_HOOK_* and more, and the agents in BC Agents would report
///   their status to that Orca pane. Orca's tmux stand-in directory leads PATH and fails outright once the ORCA_
///   variables are gone, so it is taken out of PATH too.
fn server_env_changes(vars: &[(String, String)]) -> (Vec<String>, Option<String>) {
    let drop_var = |key: &str| {
        let claude = key == "CLAUDECODE" || (key.starts_with("CLAUDE_") && key != "CLAUDE_CONFIG_DIR");
        let codex = key.starts_with("CODEX_") && key != "CODEX_HOME";
        // A launcher's `NO_COLOR` (a script, another agent's shell) would turn every agent's colors off.
        claude || codex || key.starts_with("ORCA_") || key.eq_ignore_ascii_case("NO_COLOR")
    };
    let removed = vars.iter().map(|(k, _)| k).filter(|k| drop_var(k)).cloned().collect();
    let path = vars.iter().find(|(k, _)| k == "PATH").and_then(|(_, p)| {
        let joined = without_orca_bin(p);
        (joined != *p).then_some(joined)
    });
    (removed, path)
}

/// `path` without Orca's tmux stand-in folder, as the server's PATH is started (`server_env_changes`). `bca new`
/// gives a new pane this of its own PATH, so what it checked is what the pane runs.
pub fn without_orca_bin(path: &str) -> String {
    path.split(crate::platform::PATH_SEP).filter(|d| !d.trim_end_matches('/').ends_with("/.orca/claude-agent-teams-bin")).collect::<Vec<_>>().join(&crate::platform::PATH_SEP.to_string())
}

fn crossterm_size() -> std::io::Result<(u16, u16)> {
    let (w, h) = ratatui::crossterm::terminal::size()?;
    if w == 0 || h == 0 { Err(std::io::Error::other("The terminal size is 0")) } else { Ok((w, h)) }
}

/// tmux ids as the code keeps them. tmux numbers panes (`%3`), windows (`@2`) and sessions (`$1`) once per server.
/// psmux (Windows) runs a server per session, so every session has its own `%1` and `@1`, and a `$1` target does not
/// resolve. There the ids are written session-qualified, `=claude-x:@1.%2` for a pane and `=claude-x:@1` for a
/// window, `=claude-x` for a session: unique, and each one is itself a psmux target, so code that keeps an id and
/// later passes it to `-t` works unchanged. Elsewhere `format` is returned as it is.
pub fn ids(format: &str) -> String {
    if !cfg!(windows) || !format.contains("#{") {
        return format.to_string();
    }
    format
        .replace("#{pane_id}", "\u{1}P")
        .replace("#{window_id}", "\u{1}W")
        .replace("#{session_id}", "\u{1}S")
        .replace("\u{1}P", "=#{session_name}:#{window_id}.#{pane_id}")
        .replace("\u{1}W", "=#{session_name}:#{window_id}")
        .replace("\u{1}S", "=#{session_name}")
}

/// `args` with [`ids`] applied to the formats in it: the value after `-F`, and `display-message`'s message. Other
/// arguments (keys and text sent to a pane, shell commands) are left exactly as they are.
pub fn adapt_args<I, S>(args: I) -> Vec<std::ffi::OsString>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_os_string()).collect();
    if !cfg!(windows) {
        return args;
    }
    let display = args.first().is_some_and(|a| a == "display-message" || a == "display");
    let last = args.len().saturating_sub(1);
    args.iter()
        .enumerate()
        .map(|(i, a)| {
            let format = i > 0 && args[i - 1] == "-F" || display && i == last && i > 0;
            match a.to_str() {
                Some(s) if format => ids(s).into(),
                _ => a.clone(),
            }
        })
        .collect()
}

/// The session part of a session-qualified id ([`ids`]): `=claude-x` for `=claude-x:@1.%2`. `None` for a plain id.
pub fn session_of(id: &str) -> Option<&str> {
    id.starts_with('=').then(|| id.split(':').next().unwrap_or(id))
}

/// This process's own pane, from `TMUX_PANE`, as the code keeps pane ids ([`ids`]). psmux's `TMUX_PANE` is the bare
/// per-session `%N`, so on Windows it is qualified through the workbench session, where `bca sidebar` and `bca act`
/// run. `None` outside tmux.
pub fn own_pane(tmux: &Tmux) -> Option<String> {
    let pane = std::env::var("TMUX_PANE").ok().filter(|p| !p.is_empty())?;
    if !cfg!(windows) || pane.starts_with('=') {
        return Some(pane);
    }
    tmux.run(["display-message", "-p", "-t", &format!("={SESSION}:.{pane}"), "#{pane_id}"]).ok().filter(|p| !p.is_empty())
}

pub fn run_command(mut cmd: Command) -> Res<String> {
    let out = cmd.output().map_err(|e| format!("Could not run {:?}: {e}", cmd.get_program()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{:?} failed: {}", cmd.get_program(), err.trim()))
    }
}

pub fn sidebar_command(bca: &str) -> String {
    crate::launch::shell_line(&[], &[sh_quote(bca), "sidebar".into()])
}

/// The `command-prompt` template: hands the two answers to `bca new`.
/// The answers are never spliced into a shell command: tmux escapes `%1%` into an option, and run-shell reads it
/// back with `#{q:…}`, shell-escaped, so `'` `"` `$` `;` `#` and spaces in the folder reach `bca new` as they are
/// and cannot break out into the shell.
pub fn new_prompt_template(bca: &str) -> String {
    let run = format!("{} new #{{q:@bca_new_agent}} #{{q:@bca_new_dir}} --focus", sh_quote(&bca.replace('#', "##")));
    format!("set -g @bca_new_agent \"%1%\" ; set -g @bca_new_dir \"%2%\" ; run-shell {}", tmux_dq(&run))
}

pub fn conf_text(bca: &str, tmux_bin: &str) -> String {
    // Dragging tabs: tmux's own `MouseDrag1Status swap-window -d -t=` does nothing in 3.6a (in mouse events both -s
    // and -t are the window under the mouse). Instead remember the window on press, and on release swap it with
    // the id of the window under the mouse via run-shell. Tested with a simulated mouse on 11-06.
    let t = sh_quote(tmux_bin);
    // Like browser tabs, "insert at that spot": dragged left it goes before the target, dragged right after it,
    // and the other windows shift along.
    // No shell variables: tmux expands `$` inside double quotes.
    let tm = format!("{t} -S '#{{socket_path}}'");
    let src = "'#{@bca_drag_src}'";
    let drag_end = format!(
        "[ {src} = '#{{window_id}}' ] || {{ if [ '#{{@bca_drag_idx}}' -gt '#{{window_index}}' ]; then {tm} move-window -b -s {src} -t '#{{window_id}}'; else {tm} move-window -a -s {src} -t '#{{window_id}}'; fi && {tm} select-window -t {src}; }}"
    );
    let drag_end = tmux_dq(&drag_end);
    let jump = tmux_dq(&format!("{} jump", sh_quote(bca)));
    let new_binding = tmux_dq(&new_prompt_template(bca));
    let tally = tmux_dq(&format!("#({} tally) ", sh_quote(bca)));
    let tab = tmux_dq(&window_status_format());
    let tab_current = tmux_dq(&window_status_current_format());
    let dir_prompt = "agent:,folder:";
    format!(
        r##"set -g mouse on
set -s escape-time 10
set -g history-limit 50000
set -g default-terminal "tmux-256color"
set -as terminal-features ",*:RGB"
set -s extended-keys on
set -as terminal-features ",*:extkeys"
set -as terminal-features ",*:hyperlinks"
set -g allow-passthrough on
set -g focus-events on
set -g set-clipboard on
set -g renumber-windows on
set -g base-index 1
set -g status-style "bg=default,fg=colour244"
set -g status-left " bca "
set -g status-interval 2
set -g status-right {tally}
set -g window-status-format {tab}
set -g window-status-current-format {tab_current}
set -g pane-border-style "fg=colour238"
set -g pane-active-border-style "fg=colour244"
bind j run-shell {jump}
bind s select-pane -t :.0
bind -n MouseDown1Status select-window -t= \; set -gF @bca_drag_src "#{{window_id}}" \; set -gF @bca_drag_idx "#{{window_index}}"
bind -n MouseDragEnd1Status run-shell {drag_end}
bind n command-prompt -p "{dir_prompt}" -I "claude,#{{pane_current_path}}" {new_binding}
set-hook -g client-attached "resize-pane -t :.0 -x {SIDEBAR_WIDTH}"
set-hook -g window-resized "resize-pane -t :.0 -x {SIDEBAR_WIDTH}"
set-hook -g after-select-window "resize-pane -t :.0 -x {SIDEBAR_WIDTH}"
"##
    )
}

/// tmux's own words when nothing listens on the socket: a socket file nobody serves ("no server running on …"),
/// or no socket file at all (tmux 3.8: "error connecting to … (No such file or directory)").
fn reports_no_server(error: &str) -> bool {
    error.contains("no server running on")
        || (error.contains("error connecting to")
            && (error.contains("(No such file or directory)") || error.contains("(Connection refused)")))
}

fn pane_row(line: &str) -> Option<(String, PaneInfo)> {
    let mut parts = line.split(' ');
    let pane = parts.next()?;
    let dead = parts.next()? == "1";
    let window_id = parts.next()?;
    let index = parts.next()?.parse().ok()?;
    Some((pane.to_string(), PaneInfo { dead, window_id: window_id.to_string(), index }))
}

fn parse_panes(out: &str) -> HashMap<String, PaneInfo> {
    out.lines().filter_map(pane_row).collect()
}

fn parse_snapshot(out: &str) -> PaneSnapshot {
    let mut snapshot = PaneSnapshot::default();
    for line in out.lines() {
        let (fields, title) = line.split_once('\t').unwrap_or((line, ""));
        if let Some((id, pane)) = pane_row(fields) {
            if let Some(pid) = fields.split(' ').nth(4).and_then(|p| p.parse().ok()) {
                snapshot.pids.insert(id.clone(), pid);
            }
            if !title.is_empty() {
                snapshot.titles.insert(id.clone(), title.to_string());
            }
            snapshot.panes.insert(id, pane);
        }
    }
    snapshot
}

/// The panes of one page (a tmux window), by pane_index ascending. Pane 0 is always the sidebar.
pub fn page_panes(panes: &HashMap<String, PaneInfo>, window: &str) -> Vec<(u32, String)> {
    let mut found: Vec<(u32, String)> =
        panes.iter().filter(|(_, info)| info.window_id == window).map(|(id, info)| (info.index, id.clone())).collect();
    found.sort();
    found
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn server_env_drops_parent_agent_and_orca_markers() {
        let env = vars(&[
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_CHILD_SESSION", "1"),
            ("CLAUDE_EFFORT", "xhigh"),
            ("CLAUDE_PID", "8791"),
            ("CLAUDE_CONFIG_DIR", "/u/.claude-alt"),
            ("CODEX_THREAD_ID", "t"),
            ("CODEX_HOME", "/u/.codex"),
            ("ORCA_AGENT_HOOK_ENDPOINT", "http://x"),
            ("ORCA_TAB_ID", "7"),
            ("HOME", "/u"),
            ("PATH", "/u/.orca/claude-agent-teams-bin:/Applications/Orca.app/Contents/Resources/bin:/opt/homebrew/bin:/usr/bin"),
        ]);
        let (mut removed, path) = server_env_changes(&env);
        removed.sort();
        assert_eq!(
            removed,
            ["CLAUDECODE", "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_EFFORT", "CLAUDE_PID", "CODEX_THREAD_ID", "ORCA_AGENT_HOOK_ENDPOINT", "ORCA_TAB_ID"]
        );
        assert_eq!(path.as_deref(), Some("/Applications/Orca.app/Contents/Resources/bin:/opt/homebrew/bin:/usr/bin"));
    }

    #[test]
    fn server_env_leaves_clean_shell_alone() {
        let env = vars(&[("HOME", "/u"), ("PATH", "/opt/homebrew/bin:/usr/bin")]);
        let (removed, path) = server_env_changes(&env);
        assert!(removed.is_empty());
        assert_eq!(path, None);
    }

    #[test]
    fn only_a_missing_server_counts_as_no_panes() {
        assert!(reports_no_server("\"tmux\" failed: no server running on /private/tmp/tmux-501/bca"));
        assert!(reports_no_server("\"tmux\" failed: error connecting to /private/tmp/tmux-501/bca (No such file or directory)"));
        assert!(!reports_no_server("\"tmux\" failed: lost server"));
        assert!(!reports_no_server("\"tmux\" failed: error connecting to /private/tmp/tmux-501/bca (Resource temporarily unavailable)"));
        assert!(!reports_no_server("Could not run \"tmux\": Too many open files (os error 24)"));
    }

    #[test]
    fn parse_panes_reads_dead_flag_window_and_index() {
        let m = parse_panes("%1 0 @1 0\n%5 1 @3 2\n\nbad line\n%6 0 @3");
        assert_eq!(m.len(), 2);
        assert!(!m["%1"].dead);
        assert!(m["%5"].dead);
        assert_eq!(m["%5"].window_id, "@3");
        assert_eq!(m["%5"].index, 2);
    }

    #[test]
    fn snapshot_preserves_titles_and_accepts_a_pane_without_one() {
        let table = parse_snapshot("%1 0 @1 0 501\tReview draft\tPart two\n%2 1 @2 1\t\ninvalid\ttitle\n%3 0 @3 4");
        assert_eq!(table.panes.len(), 3);
        assert_eq!(table.titles.len(), 1);
        assert_eq!(table.titles["%1"], "Review draft\tPart two");
        assert!(table.panes["%2"].dead);
        assert_eq!(table.panes["%3"].index, 4);
        assert_eq!(table.pids["%1"], 501);
        assert_eq!(table.pids.len(), 1, "a line without a pid still lists its pane");
    }

    #[test]
    fn page_panes_sorted_by_index_for_one_window() {
        let m = parse_panes("%9 0 @2 2\n%3 0 @2 0\n%4 0 @5 0\n%7 0 @2 1");
        assert_eq!(page_panes(&m, "@2"), [(0, "%3".to_string()), (1, "%7".to_string()), (2, "%9".to_string())]);
        assert!(page_panes(&m, "@8").is_empty());
    }

    #[test]
    fn a_running_server_keeps_its_tmux_then_the_persons_own_then_the_bundled_one() {
        let dir = std::env::temp_dir().join(format!("bca-tmux-choice-{}", std::process::id()));
        let (mine, bundled) = (dir.join("mine"), dir.join("bundled"));
        fs::create_dir_all(&mine).unwrap();
        fs::create_dir_all(&bundled).unwrap();
        for bin in [mine.join("tmux"), bundled.join("tmux")] {
            fs::write(&bin, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        let b = bundled.join("tmux");
        let none: [&Path; 0] = [];
        let (m, p) = (mine.to_string_lossy().into_owned(), mine.join("tmux"));
        assert_eq!(choose_tmux(Some(&b), &[&p], &m, Some(&b)), b, "the running server's tmux wins");
        assert_eq!(choose_tmux(None, &[&p], "/nonexistent", Some(&b)), p, "then Homebrew's");
        assert_eq!(choose_tmux(None, &none, &m, Some(&b)), p, "then one on PATH");
        assert_eq!(choose_tmux(None, &none, "/nonexistent", Some(&b)), b, "then the bundled one");
        assert_eq!(choose_tmux(None, &none, "/nonexistent", None), PathBuf::from("tmux"));
        let orca = dir.join(".orca/claude-agent-teams-bin");
        fs::create_dir_all(&orca).unwrap();
        fs::copy(&b, orca.join("tmux")).unwrap();
        assert_eq!(choose_tmux(None, &none, &orca.to_string_lossy(), Some(&b)), b, "Orca's stand-in is skipped");
        let gone = dir.join("gone/tmux");
        assert_eq!(choose_tmux(Some(&gone), &none, "/nonexistent", Some(&b)), b, "a tmux that is gone is skipped");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_template_shape() {
        assert_eq!(
            new_prompt_template("/p/bca"),
            "set -g @bca_new_agent \"%1%\" ; set -g @bca_new_dir \"%2%\" ; run-shell \"'/p/bca' new #{q:@bca_new_agent} #{q:@bca_new_dir} --focus\""
        );
    }

    #[test]
    fn prompt_answers_never_land_in_the_shell_command() {
        // The answers reach the shell only through tmux-escaped options and #{q:…}; no %1 %2 spliced into the template
        let t = new_prompt_template("/p/it's #x/bca");
        let run = t.split(" ; ").last().unwrap();
        assert!(run.starts_with("run-shell ") && !run.contains("%1") && !run.contains("%2"), "{run}");
        // The bca path itself is quoted too, so run-shell does not read `#` as a format
        assert!(run.contains(r#"'/p/it'\\''s ##x/bca' new"#), "{run}");
    }

    #[test]
    fn conf_has_required_bindings() {
        let c = conf_text("/p/bca", "/opt/tmux");
        // Dragging tabs: remember the pressed window, swap it with the one under the mouse on release; focus follows it
        assert!(c.contains(
            "bind -n MouseDown1Status select-window -t= \\; set -gF @bca_drag_src \"#{window_id}\" \\; set -gF @bca_drag_idx \"#{window_index}\"\n"
        ));
        let end = c.lines().find(|l| l.starts_with("bind -n MouseDragEnd1Status run-shell ")).expect("drag end binding");
        // Dragged left inserts before (-b), dragged right after (-a), dropped on itself stays; focus follows it
        for part in [
            "[ '#{@bca_drag_src}' = '#{window_id}' ] ||",
            "if [ '#{@bca_drag_idx}' -gt '#{window_index}' ]",
            "'/opt/tmux' -S '#{socket_path}' move-window -b -s '#{@bca_drag_src}' -t '#{window_id}'",
            "'/opt/tmux' -S '#{socket_path}' move-window -a -s '#{@bca_drag_src}' -t '#{window_id}'",
            "'/opt/tmux' -S '#{socket_path}' select-window -t '#{@bca_drag_src}'",
        ] {
            assert!(end.contains(part), "{part}");
        }
        assert!(!end.contains("\\$") && !end.contains("swap-window"));
        assert!(!c.contains("MouseDrag1Status"));
        assert!(c.contains("bind j run-shell \"'/p/bca' jump\"\n"));
        assert!(c.contains("bind s select-pane -t :.0\n"));
        assert!(c.contains(
            "bind n command-prompt -p \"agent:,folder:\" -I \"claude,#{pane_current_path}\" \"set -g @bca_new_agent \\\"%1%\\\" ; set -g @bca_new_dir \\\"%2%\\\" ; run-shell \\\"'/p/bca' new #{q:@bca_new_agent} #{q:@bca_new_dir} --focus\\\"\"\n"
        ));
        // Whenever the window size changes (attach, resizing, switching to another agent's window) the sidebar goes
        // back to its fixed width instead of stretching
        for hook in ["client-attached", "window-resized", "after-select-window"] {
            assert!(c.contains(&format!("set-hook -g {hook} \"resize-pane -t :.0 -x 32\"\n")), "{hook}");
        }
        assert!(!c.contains("pane-base-index"));
        // Tab bar: each page's dot and name, the count waiting for you on the right, refreshed every 2 seconds
        assert!(c.contains("set -g status-interval 2\n"));
        assert!(c.contains("set -g status-right \"#('/p/bca' tally) \"\n"));
        let tab_line = c.lines().find(|l| l.starts_with("set -g window-status-format ")).unwrap();
        assert!(tab_line.contains("#{P:") && tab_line.contains("#{@bca_status}") && tab_line.ends_with("#W\""), "{tab_line}");
        let current_line = c.lines().find(|l| l.starts_with("set -g window-status-current-format ")).unwrap();
        assert!(current_line.contains("#{P:") && current_line.ends_with("#[fg=colour255,bold] #W\""), "{current_line}");
        assert!(c.contains("set -g base-index 1\n"));
    }
}

#[cfg(all(test, windows))]
mod windows_ids {
    use super::*;

    #[test]
    fn ids_are_session_qualified_psmux_targets() {
        assert_eq!(ids("#{pane_id} #{window_id}"), "=#{session_name}:#{window_id}.#{pane_id} =#{session_name}:#{window_id}");
        assert_eq!(ids("#{session_id} #{pane_id}"), "=#{session_name} =#{session_name}:#{window_id}.#{pane_id}");
        assert_eq!(ids("#{pane_dead} #{pane_title}"), "#{pane_dead} #{pane_title}");
    }

    #[test]
    fn only_formats_are_rewritten() {
        let args = adapt_args(["send-keys", "-t", "=a:@1.%1", "#{pane_id}"]);
        assert_eq!(args[3], "#{pane_id}", "text typed into a pane stays as it is");
        let args = adapt_args(["list-panes", "-a", "-F", "#{pane_id}"]);
        assert_eq!(args[3], "=#{session_name}:#{window_id}.#{pane_id}");
        let args = adapt_args(["display-message", "-p", "-t", "=a:", "#{window_id}"]);
        assert_eq!(args[4], "=#{session_name}:#{window_id}");
    }

    #[test]
    fn the_session_of_an_id() {
        assert_eq!(session_of("=claude-x:@1.%2"), Some("=claude-x"));
        assert_eq!(session_of("=claude-x"), Some("=claude-x"));
        assert_eq!(session_of("%2"), None);
    }
}
