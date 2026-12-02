//! 和 tmux 打交道：专用 socket、专用配置、起服务、窗格查询。

use crate::platform::Canonical;
use crate::agent::{self, Agent, PaneInfo, Res, now_secs, shifu_home};
use crate::launch::{sh_quote, tmux_dq};
use crate::status::Status;
use crate::tabs::{window_status_current_format, window_status_format};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SESSION: &str = "shifu";
pub const SIDEBAR_WIDTH: &str = "32";

/// The scope flag for Shifu's own per-pane options (`@shifu_status`…). psmux, the tmux of Windows, has no pane-scoped
/// user options; there each agent's pane is alone in its window, so the window carries them and `#{@shifu_…}` in a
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

/// Which tmux to run, for the server on `SHIFU_SOCKET` (default `shifu`). See `tmux_bin_for`.
pub fn find_tmux_bin() -> PathBuf {
    let socket = std::env::var("SHIFU_SOCKET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "shifu".to_string());
    tmux_bin_for(&socket)
}

/// Which tmux to run for the server on `socket`: `SHIFU_TMUX`; else, while that server runs, the tmux Shifu started
/// it with (a different tmux may not talk to it); else the person's own (Homebrew, /usr/local, PATH); else the one
/// shipped with Shifu (`bundled_tmux`); else a bare `tmux`.
pub fn tmux_bin_for(socket: &str) -> PathBuf {
    if let Some(p) = std::env::var_os("SHIFU_TMUX").filter(|p| !p.is_empty()) {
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

/// The tmux shipped with Shifu, next to this executable: `Shifu.app/Contents/Resources/bin/tmux` (beside the
/// bundled CLI, or found from the app's own `Contents/MacOS`), or the download package's `bin/tmux`; for a CLI
/// installed on its own (`~/.cargo/bin/shifu`), an installed Shifu.app's.
pub fn bundled_tmux() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let app = "Applications/Shifu.app/Contents/Resources/bin/tmux";
    [dir.join("tmux"), dir.join("../Resources/bin/tmux"), home.join(app), Path::new("/").join(app)]
        .into_iter()
        .find(|p| is_executable(p))
        .map(|p| p.canonical().unwrap_or(p))
}

/// Where tmux keeps the socket for `-L socket`.
fn socket_path(socket: &str) -> PathBuf {
    let dir = std::env::var_os("TMUX_TMPDIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    dir.join(format!("tmux-{}", crate::platform::user_id())).join(socket)
}

/// Names the tmux that started this home's server (written when Shifu starts it).
fn started_with_file() -> PathBuf {
    shifu_home().join("tmux-bin")
}

impl Tmux {
    /// The tmux program this server is driven with (Shifu's bundled one, when that is the one in use).
    pub fn bin(&self) -> &Path {
        &self.bin
    }

    pub fn from_env() -> Tmux {
        let socket = std::env::var("SHIFU_SOCKET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "shifu".to_string());
        Tmux { bin: tmux_bin_for(&socket), socket, conf: shifu_home().join("tmux.conf") }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("-L").arg(&self.socket).arg("-f").arg(&self.conf);
        cmd
    }

    /// 可能起新服务的那条命令：服务里所有窗口都继承这里的环境，所以在这里清掉父会话的标记（见 `server_env_changes`）。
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
        cmd
    }

    /// Remembers which tmux may start the server (see `tmux_bin_for`); while one runs this is the tmux it was
    /// started with already. A bare name is not worth keeping.
    fn record_server_bin(&self) {
        if self.bin.is_absolute() {
            let _ = fs::write(started_with_file(), self.bin.to_string_lossy().as_bytes());
        }
    }

    /// 跑一条 tmux 命令，成功返回去掉末尾换行的 stdout。
    pub fn run<I, S>(&self, args: I) -> Res<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command();
        cmd.args(args);
        run_command(cmd)
    }

    /// Held by every launch on this socket from its look at the panes (or at whether the server runs) until its
    /// new pane is on its record, or rolled back: the desktop's `start_session` and `shifu new` alike. Otherwise a
    /// launch holding a "no server" answer from a moment ago takes a pane another launch just recorded for lost.
    /// The file sits beside tmux's socket, so every Shifu home using this server shares it. Released on drop or
    /// when the process dies.
    pub fn start_lock(&self) -> Res<fs::File> {
        let socket = socket_path(&self.socket);
        let dir = socket.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/tmp"));
        // tmux makes this folder itself with these permissions, and refuses one others can open.
        crate::platform::create_dir_mode(&dir, 0o700)
            .map_err(|e| format!("create {} failed: {e}", dir.display()))?;
        let path = dir.join(format!("{}.shifu-start.lock", self.socket));
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)
            .map_err(|e| format!("open {} failed: {e}", path.display()))?;
        file.lock().map_err(|e| format!("lock {} failed: {e}", path.display()))?;
        Ok(file)
    }

    /// 当前进程就在这个 tmux 服务里（`TMUX` 的 socket 路径以 `/<socket>` 结尾）。
    pub fn inside(&self) -> bool {
        let var = std::env::var("TMUX").unwrap_or_default();
        var.split(',').next().is_some_and(|path| path.ends_with(&format!("/{}", self.socket)))
    }

    /// 用 attach 替换当前进程；只在失败时返回错误。清掉 `TMUX` 以允许从别的 tmux 里嵌套打开。
    pub fn exec_attach(&self) -> String {
        let err = crate::platform::exec(self.command().args(["attach", "-t", &format!("={SESSION}")]).env_remove("TMUX"));
        crate::trf!("无法 attach tmux: {err}", "Could not attach tmux: {err}")
    }

    /// 全部窗格；服务没起时返回空表（所有窗格当作不存在）。A failed query also reads as empty here: use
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
        parse_snapshot(&out)
    }

    /// Ensure the CLI workbench exists, starting tmux if needed. The caller holds `start_lock`.
    pub fn ensure_session(&self, cwd: &Path, shifu: &Path) -> Res<()> {
        let shifu_str = shifu.to_string_lossy();
        let conf = conf_text(&shifu_str, &self.bin.to_string_lossy());
        if self.run(["has-session", "-t", &format!("={SESSION}")]).is_ok() {
            // 服务已在跑：升级后配置变了就写回并重新载入，不用重启 tmux（agent 照跑）
            if fs::read_to_string(&self.conf).ok().as_deref() != Some(conf.as_str()) {
                fs::write(&self.conf, &conf).map_err(|e| crate::trf!("写 {} 失败: {e}", "Could not write {}: {e}", self.conf.display()))?;
                self.run(["source-file".to_string(), self.conf.to_string_lossy().to_string()])?;
            }
            return Ok(());
        }
        self.forget_lost_panes(None)?;
        let home = shifu_home();
        fs::create_dir_all(&home).map_err(|e| crate::trf!("创建 {} 失败: {e}", "Could not create {}: {e}", home.display()))?;
        fs::write(&self.conf, &conf).map_err(|e| crate::trf!("写 {} 失败: {e}", "Could not write {}: {e}", self.conf.display()))?;

        let mut cmd = self.server_command();
        cmd.args(["new-session", "-d", "-P", "-F", "#{pane_id}", "-s", SESSION, "-n", "home", "-c"]).arg(cwd);
        // 用当前终端大小建，之后 attach 时侧栏宽度不会被按比例拉伸
        if let Ok((w, h)) = crossterm_size() {
            cmd.args(["-x", &w.to_string(), "-y", &h.to_string()]);
        }
        let shell_pane = run_command(cmd)?;
        self.run(["split-window", "-h", "-b", "-l", SIDEBAR_WIDTH, "-t", &shell_pane, &sidebar_command(&shifu_str)])?;
        self.run(["select-pane", "-t", &shell_pane])?;
        Ok(())
    }
}

/// 起 tmux 服务前要清掉的环境：所有窗口都继承服务的环境，所以只在这里清一次。
/// 返回（要删的变量名，改过的 PATH；PATH 不用改时为 None）。
///
/// - 从 Claude Code 会话里起服务时会带上 CLAUDECODE、CLAUDE_CODE_CHILD_SESSION、CLAUDE_PID、
///   CLAUDE_EFFORT 等；新开的 Claude 会因此停存会话记录、沿用父会话的设置（11-06 实测）。
///   CLAUDE_CONFIG_DIR、CODEX_HOME 是用户自己的配置位置，保留。
/// - 从 Orca 终端里起服务时会带上 ORCA_AGENT_HOOK_* 等，Shifu 里的 agent 会把状态报给 Orca 那个窗格；
///   Orca 的 tmux 替身目录在 PATH 最前面，去掉 ORCA_ 变量后它会直接报错，所以一并从 PATH 拿掉。
fn server_env_changes(vars: &[(String, String)]) -> (Vec<String>, Option<String>) {
    let drop_var = |key: &str| {
        let claude = key == "CLAUDECODE" || (key.starts_with("CLAUDE_") && key != "CLAUDE_CONFIG_DIR");
        let codex = key.starts_with("CODEX_") && key != "CODEX_HOME";
        claude || codex || key.starts_with("ORCA_")
    };
    let removed = vars.iter().map(|(k, _)| k).filter(|k| drop_var(k)).cloned().collect();
    let path = vars.iter().find(|(k, _)| k == "PATH").and_then(|(_, p)| {
        let joined = without_orca_bin(p);
        (joined != *p).then_some(joined)
    });
    (removed, path)
}

/// `path` without Orca's tmux stand-in folder, as the server's PATH is started (`server_env_changes`). `shifu new`
/// gives a new pane this of its own PATH, so what it checked is what the pane runs.
pub fn without_orca_bin(path: &str) -> String {
    path.split(crate::platform::PATH_SEP).filter(|d| !d.trim_end_matches('/').ends_with("/.orca/claude-agent-teams-bin")).collect::<Vec<_>>().join(&crate::platform::PATH_SEP.to_string())
}

fn crossterm_size() -> std::io::Result<(u16, u16)> {
    let (w, h) = ratatui::crossterm::terminal::size()?;
    if w == 0 || h == 0 { Err(std::io::Error::other(crate::lang::tr("终端大小为 0", "The terminal size is 0"))) } else { Ok((w, h)) }
}

pub fn run_command(mut cmd: Command) -> Res<String> {
    let out = cmd.output().map_err(|e| crate::trf!("无法运行 {:?}: {e}", "Could not run {:?}: {e}", cmd.get_program()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(crate::trf!("{:?} 失败: {}", "{:?} failed: {}", cmd.get_program(), err.trim()))
    }
}

pub fn sidebar_command(shifu: &str) -> String {
    crate::launch::shell_line(&[], &[sh_quote(shifu), "sidebar".into()])
}

/// `command-prompt` 用的模板：把两个回答交给 `shifu new`。
/// 回答不直接拼进 shell 命令：`%1%` 由 tmux 转义后存进选项，run-shell 再用 `#{q:…}` 取出并按 shell 规则转义，
/// 所以目录里的 `'` `"` `$` `;` `#` 和空格都原样传到 `shifu new`，跑不出 shell。
pub fn new_prompt_template(shifu: &str) -> String {
    let run = format!("{} new #{{q:@shifu_new_agent}} #{{q:@shifu_new_dir}} --focus", sh_quote(&shifu.replace('#', "##")));
    format!("set -g @shifu_new_agent \"%1%\" ; set -g @shifu_new_dir \"%2%\" ; run-shell {}", tmux_dq(&run))
}

pub fn conf_text(shifu: &str, tmux_bin: &str) -> String {
    // 拖标签：tmux 自带的 `MouseDrag1Status swap-window -d -t=` 在 3.6a 里不动（鼠标事件里 -s 和 -t 都是鼠标下那一页）。
    // 改成按下时记住这一页，松开时用 run-shell 拿鼠标下那一页的 id 对调。11-06 用模拟鼠标实测可用。
    let t = sh_quote(tmux_bin);
    // 像浏览器标签一样「插到那个位置」：往左拖插在目标前面，往右拖插在后面，其他页顺次挪开。
    // 不用 shell 变量：tmux 会在双引号里展开 `$`。
    let tm = format!("{t} -S '#{{socket_path}}'");
    let src = "'#{@shifu_drag_src}'";
    let drag_end = format!(
        "[ {src} = '#{{window_id}}' ] || {{ if [ '#{{@shifu_drag_idx}}' -gt '#{{window_index}}' ]; then {tm} move-window -b -s {src} -t '#{{window_id}}'; else {tm} move-window -a -s {src} -t '#{{window_id}}'; fi && {tm} select-window -t {src}; }}"
    );
    let drag_end = tmux_dq(&drag_end);
    let jump = tmux_dq(&format!("{} jump", sh_quote(shifu)));
    let new_binding = tmux_dq(&new_prompt_template(shifu));
    let tally = tmux_dq(&format!("#({} tally) ", sh_quote(shifu)));
    let tab = tmux_dq(&window_status_format());
    let tab_current = tmux_dq(&window_status_current_format());
    let dir_prompt = crate::lang::tr("agent:,目录:", "agent:,folder:");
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
set -g status-left " shifu "
set -g status-interval 2
set -g status-right {tally}
set -g window-status-format {tab}
set -g window-status-current-format {tab_current}
set -g pane-border-style "fg=colour238"
set -g pane-active-border-style "fg=colour244"
bind j run-shell {jump}
bind s select-pane -t :.0
bind -n MouseDown1Status select-window -t= \; set -gF @shifu_drag_src "#{{window_id}}" \; set -gF @shifu_drag_idx "#{{window_index}}"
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

/// 一页（一个 tmux 窗口）里的窗格，按 pane_index 从小到大。第 0 个永远是侧栏。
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
        assert!(reports_no_server("\"tmux\" 失败: no server running on /private/tmp/tmux-501/shifu"));
        assert!(reports_no_server("\"tmux\" 失败: error connecting to /private/tmp/tmux-501/shifu (No such file or directory)"));
        assert!(!reports_no_server("\"tmux\" 失败: lost server"));
        assert!(!reports_no_server("\"tmux\" 失败: error connecting to /private/tmp/tmux-501/shifu (Resource temporarily unavailable)"));
        assert!(!reports_no_server("无法运行 \"tmux\": Too many open files (os error 24)"));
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
        let table = parse_snapshot("%1 0 @1 0 501\tReview draft\t第二部分\n%2 1 @2 1\t\ninvalid\ttitle\n%3 0 @3 4");
        assert_eq!(table.panes.len(), 3);
        assert_eq!(table.titles.len(), 1);
        assert_eq!(table.titles["%1"], "Review draft\t第二部分");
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
        let dir = std::env::temp_dir().join(format!("shifu-tmux-choice-{}", std::process::id()));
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
            new_prompt_template("/p/shifu"),
            "set -g @shifu_new_agent \"%1%\" ; set -g @shifu_new_dir \"%2%\" ; run-shell \"'/p/shifu' new #{q:@shifu_new_agent} #{q:@shifu_new_dir} --focus\""
        );
    }

    #[test]
    fn prompt_answers_never_land_in_the_shell_command() {
        // 回答只经 tmux 转义后的选项和 #{q:…} 进入 shell，模板里没有直接拼进去的 %1 %2
        let t = new_prompt_template("/p/it's #x/shifu");
        let run = t.split(" ; ").last().unwrap();
        assert!(run.starts_with("run-shell ") && !run.contains("%1") && !run.contains("%2"), "{run}");
        // shifu 的路径本身也加引号，`#` 不被 run-shell 当成格式
        assert!(run.contains(r#"'/p/it'\\''s ##x/shifu' new"#), "{run}");
    }

    #[test]
    fn conf_has_required_bindings() {
        let c = conf_text("/p/shifu", "/opt/tmux");
        // 拖标签：按下时记住按的是哪一页，松开时和鼠标下面那一页对调，焦点跟着被拖的页
        assert!(c.contains(
            "bind -n MouseDown1Status select-window -t= \\; set -gF @shifu_drag_src \"#{window_id}\" \\; set -gF @shifu_drag_idx \"#{window_index}\"\n"
        ));
        let end = c.lines().find(|l| l.starts_with("bind -n MouseDragEnd1Status run-shell ")).expect("drag end binding");
        // 拖到左边插在前面（-b），拖到右边插在后面（-a），拖回自己不动，焦点跟着被拖的页
        for part in [
            "[ '#{@shifu_drag_src}' = '#{window_id}' ] ||",
            "if [ '#{@shifu_drag_idx}' -gt '#{window_index}' ]",
            "'/opt/tmux' -S '#{socket_path}' move-window -b -s '#{@shifu_drag_src}' -t '#{window_id}'",
            "'/opt/tmux' -S '#{socket_path}' move-window -a -s '#{@shifu_drag_src}' -t '#{window_id}'",
            "'/opt/tmux' -S '#{socket_path}' select-window -t '#{@shifu_drag_src}'",
        ] {
            assert!(end.contains(part), "{part}");
        }
        assert!(!end.contains("\\$") && !end.contains("swap-window"));
        assert!(!c.contains("MouseDrag1Status"));
        assert!(c.contains("bind j run-shell \"'/p/shifu' jump\"\n"));
        assert!(c.contains("bind s select-pane -t :.0\n"));
        assert!(c.contains(
            "bind n command-prompt -p \"agent:,目录:\" -I \"claude,#{pane_current_path}\" \"set -g @shifu_new_agent \\\"%1%\\\" ; set -g @shifu_new_dir \\\"%2%\\\" ; run-shell \\\"'/p/shifu' new #{q:@shifu_new_agent} #{q:@shifu_new_dir} --focus\\\"\"\n"
        ));
        // 窗口大小变了（attach、拖动窗口、切到别的 agent 窗口）都把侧栏拉回固定宽度，不按比例拉伸
        for hook in ["client-attached", "window-resized", "after-select-window"] {
            assert!(c.contains(&format!("set-hook -g {hook} \"resize-pane -t :.0 -x 32\"\n")), "{hook}");
        }
        assert!(!c.contains("pane-base-index"));
        // 标签栏：每页的圆点和页名，右边是「在等你」的数量，每 2 秒刷新
        assert!(c.contains("set -g status-interval 2\n"));
        assert!(c.contains("set -g status-right \"#('/p/shifu' tally) \"\n"));
        let tab_line = c.lines().find(|l| l.starts_with("set -g window-status-format ")).unwrap();
        assert!(tab_line.contains("#{P:") && tab_line.contains("#{@shifu_status}") && tab_line.ends_with("#W\""), "{tab_line}");
        let current_line = c.lines().find(|l| l.starts_with("set -g window-status-current-format ")).unwrap();
        assert!(current_line.contains("#{P:") && current_line.ends_with("#[fg=colour255,bold] #W\""), "{current_line}");
        assert!(c.contains("set -g base-index 1\n"));
    }
}
