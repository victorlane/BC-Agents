//! Which agent CLIs are installed on this Mac, the way the user's own terminal finds them.
//!
//! A Finder-launched app gets PATH=/usr/bin:/bin:/usr/sbin:/sbin, so a fixed list of folders used to stand in for
//! the user's PATH and the new-agent picker offered every agent BC Agents knows, installed or not. Like Orca, BC Agents now
//! asks the user's login shell for its PATH (cached for the next launch), adds the common install folders a shell
//! might not list (nvm, volta, asdf, mise, pnpm, bun, …), and looks for each agent's program there: a file check,
//! nothing is run. Sessions the app starts get the same PATH, so what was found also starts.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::RwLock;
use std::time::Duration;

// Which agents exist, their names, programs and install pages: `agents_spec::AGENTS`, in the picker's order.

/// What was found for one agent.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Found {
    pub kind: String,
    pub name: String,
    /// Full path of the program; `None` when it is not installed.
    pub path: Option<String>,
    pub install_url: String,
    /// One terminal command that installs it, when there is one (`agents_spec`); else only `install_url`.
    pub install_command: Option<String>,
    /// The command that signs in, for agents that have one; the others sign in inside the agent.
    pub login_command: Option<String>,
    /// Whether its sign-in was found: only for agents whose credentials sit in a known file (`signed_in`), only
    /// once it is installed, and filled in by the app's report (`None` from `detect`, which is called often).
    pub signed_in: Option<bool>,
    /// `built-in` (status hooks), `plain` (a table row without hooks) or `agents.json` (the user's own).
    pub source: String,
    /// How it reports status (`agents_spec::Hooks::name`); `none` for plain agents.
    pub hooks: String,
    /// Offered only when found: a missing one is not named under 未安装 (extra plain rows, the user's own).
    pub extra: bool,
}

/// The common install folders a login shell may not list (or there is no login shell answer yet). Missing folders
/// are left out; nvm's are one per installed Node version.
pub fn fallback_dirs(home: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let mut dirs = crate::platform::windows_fallback_dirs(home);
        dirs.extend(crate::node_runtime::bin_dirs(home));
        return dirs;
    }
    #[allow(unreachable_code)]
    let mut dirs = vec![
        format!("{home}/.kimi-code/bin"),
        format!("{home}/.local/bin"),
        format!("{home}/.cargo/bin"),
        "/opt/homebrew/bin".into(),
        "/opt/homebrew/sbin".into(),
        "/usr/local/bin".into(),
        "/opt/local/bin".into(),
        format!("{home}/.volta/bin"),
        format!("{home}/.asdf/shims"),
        format!("{home}/.local/share/mise/shims"),
        format!("{home}/Library/pnpm"),
        format!("{home}/.yarn/bin"),
        format!("{home}/.bun/bin"),
        format!("{home}/.npm-global/bin"),
        format!("{home}/.nix-profile/bin"),
        "/nix/var/nix/profiles/default/bin".into(),
    ];
    // Newest Node first, as `nvm use` of the latest would put it.
    if let Ok(entries) = std::fs::read_dir(format!("{home}/.nvm/versions/node")) {
        let mut versions: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path().join("bin"))).collect();
        versions.sort_by_key(|v| std::cmp::Reverse(node_version(v)));
        dirs.extend(versions.into_iter().map(|p| p.to_string_lossy().into_owned()));
    }
    // BC Agents' own Node and the agents installed with it, last: anything the user installed is found first.
    dirs.extend(crate::node_runtime::bin_dirs(home));
    dirs
}

/// `…/v22.11.0/bin` → (22, 11, 0); anything else sorts last.
fn node_version(bin: &Path) -> (u32, u32, u32) {
    let name = bin.parent().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or("");
    let mut parts = name.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// The lists in order, each folder once (first place wins), empty entries dropped.
pub fn merge_paths(lists: &[&str]) -> String {
    let mut dirs: Vec<&str> = Vec::new();
    for list in lists {
        for dir in list.split(crate::platform::PATH_SEP).filter(|d| !d.is_empty()) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs.join(&crate::platform::PATH_SEP.to_string())
}

const START: &str = "__BCA_PATH_START__";
const END: &str = "__BCA_PATH_END__";

/// The PATH between the markers; a shell's greeting or rc-file output around it is ignored.
pub fn parse_shell_output(out: &str) -> Option<String> {
    let rest = &out[out.find(START)? + START.len()..];
    let path = rest[..rest.find(END)?].trim();
    (!path.is_empty()).then(|| path.to_string())
}

/// Asks the user's login shell (`$SHELL -ilc`, as their terminal starts it) for its PATH. `None` on a shell that
/// fails, prints no PATH, or takes longer than `timeout` (it is killed). Runs rc files, so call it off the UI thread.
pub fn login_shell_path(shell: &str, timeout: Duration) -> Option<String> {
    if cfg!(windows) {
        // Windows keeps the PATH in the registry, not a login shell: read the machine's and the user's as they are
        // now, so an agent installed after the app started (npm, winget) is found without a restart.
        let _ = shell;
        let script = "[Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')";
        let mut command = crate::platform::shell(script);
        command.stdin(Stdio::null());
        let limits = crate::subprocess::Limits { timeout, max_bytes: SHELL_OUTPUT_LIMIT, own_group: true };
        let out = crate::subprocess::run(&mut command, &limits).ok()?;
        out.status.filter(|s| s.success())?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return (!path.is_empty()).then_some(path);
    }
    let script = format!("printf '%s%s%s' '{START}' \"$PATH\" '{END}'");
    let mut command = crate::platform::command(shell);
    command
        .args(["-ilc", &script])
        .stdin(Stdio::null())
        // Some rc files only skip their interactive extras (prompts, auto-updates) for a dumb terminal.
        .env("TERM", "dumb");
    // Both streams are read while the shell runs, so a chatty rc file cannot fill a pipe and stall it.
    // No own process group: an interactive shell may want the terminal's foreground.
    let limits = crate::subprocess::Limits { timeout, max_bytes: SHELL_OUTPUT_LIMIT, own_group: false };
    let out = crate::subprocess::run(&mut command, &limits).ok()?;
    out.status?;
    parse_shell_output(&String::from_utf8_lossy(&out.stdout))
}

/// What is kept of a login shell's output; an rc file printing more than this hides the PATH (`None`).
const SHELL_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

/// `path` is a file this user may run (symlinks followed).
pub fn is_executable(path: &Path) -> bool {
    crate::platform::is_executable(path)
}

/// The first `name` in `path` that is an executable file.
pub fn find_program(path: &str, names: &[&str]) -> Option<PathBuf> {
    names.iter().find_map(|name| {
        crate::platform::split_paths(path)
            .flat_map(|d| crate::platform::program_names(name).into_iter().map(move |n| Path::new(d).join(n)))
            .find(|p| is_executable(p))
    })
}

/// The `bca` CLI the app's agents, hooks and 项目经理 call, as a path that runs. Tried in order: `explicit`
/// (`BCA_APP_BCA`; a bare name is looked up in `path`), `bundled` (the copy inside BC Agents.app, or for the CLI
/// itself its own executable), `~/.cargo/bin/bca` (where a separately installed CLI goes), then `bca` in `path`.
/// A candidate that is not an executable file is skipped. `None` when none runs.
pub fn resolve_bca(explicit: Option<&str>, bundled: Option<&Path>, user_home: &str, path: &str) -> Option<String> {
    let explicit = explicit.filter(|b| !b.is_empty()).and_then(|b| {
        if crate::platform::looks_like_path(b) { Some(PathBuf::from(b)).filter(|p| is_executable(p)) } else { find_program(path, &[b]) }
    });
    let cargo = (!user_home.is_empty()).then(|| Path::new(user_home).join(".cargo/bin/bca"));
    explicit
        .or_else(|| bundled.filter(|p| is_executable(p)).map(Path::to_path_buf))
        .or_else(|| cargo.filter(|p| is_executable(p)))
        .or_else(|| find_program(path, &["bca"]))
        .map(|p| p.to_string_lossy().into_owned())
}

/// `bin` (a `Config::bca_bin`) can be run: a path that is an executable file, or a bare name found on the agents'
/// PATH. What gates the 项目经理, whose instructions start with `bca status`.
pub fn bca_usable(bin: &str) -> bool {
    if crate::platform::looks_like_path(bin) {
        return is_executable(Path::new(bin));
    }
    let path = agent_path().or_else(|| std::env::var("PATH").ok()).unwrap_or_default();
    !bin.is_empty() && find_program(&path, &[bin]).is_some()
}

/// The one-line installer for agent `id`: `BCA_INSTALL_<ID>` when set (so the one-click install can be tried with
/// a harmless script), else the table's.
pub fn install_command(id: &str, table: Option<&str>) -> Option<String> {
    let key = format!("BCA_INSTALL_{}", id.to_ascii_uppercase().replace('-', "_"));
    std::env::var(key).ok().filter(|c| !c.trim().is_empty()).or_else(|| table.map(Into::into))
}

/// Where `npm install -g` falls back to when npm's own global folder is not this user's to write: the per-user prefix
/// npm's docs suggest. Its `bin` is in `fallback_dirs`, so what lands there is found and started without a restart.
pub const USER_NPM_PREFIX: &str = "~/.npm-global";

/// The global prefix of the npm at `npm` (as found on the PATH, not resolved): `NPM_CONFIG_PREFIX`, else `prefix=`
/// in `~/.npmrc`, else the folder above npm's `bin` (`/usr/local` for the nodejs.org installer, `/opt/homebrew`,
/// an nvm version folder). Read from files, so nothing is run.
pub fn npm_global_prefix(npm: &Path, home: &str, var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let expand = |p: &str| match p.strip_prefix("~/") {
        Some(rest) => PathBuf::from(home).join(rest),
        None => PathBuf::from(p.replace("${HOME}", home).replace("$HOME", home)),
    };
    if let Some(p) = var("NPM_CONFIG_PREFIX").or_else(|| var("npm_config_prefix")).filter(|p| !p.trim().is_empty()) {
        return Some(expand(p.trim()));
    }
    let npmrc = std::fs::read_to_string(Path::new(home).join(".npmrc")).unwrap_or_default();
    let configured = npmrc.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "prefix").then(|| value.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
    });
    if let Some(p) = configured {
        return Some(expand(&p));
    }
    npm.parent()?.parent().map(Path::to_path_buf)
}

/// This user may create files in `dir`, or (when it is not there yet) in the nearest folder above it that is.
pub fn dir_writable(dir: &Path) -> bool {
    crate::platform::dir_writable(dir)
}

/// `npm install -g` can write under `prefix`: its `lib/node_modules` and its `bin`.
pub fn npm_prefix_writable(prefix: &Path) -> bool {
    dir_writable(&prefix.join("lib/node_modules")) && dir_writable(&prefix.join("bin"))
}

/// The line the one-click install types. An `npm install -g …` whose global folder this user cannot write (Node
/// from the nodejs.org installer puts it in root-owned `/usr/local`, so it fails with EACCES) installs into
/// `USER_NPM_PREFIX` instead; never with sudo. Every other command is typed as it is.
pub fn install_line(command: &str, global_writable: bool) -> String {
    match command.strip_prefix("npm install -g ") {
        Some(rest) if !global_writable => format!("npm install -g --prefix {USER_NPM_PREFIX} {rest}"),
        _ => command.to_string(),
    }
}

/// The install line for the npm found in `path`: the user's own (`install_line`), else BC Agents' Node, installed first
/// by `bca_bin` when it is not there yet (`node_runtime::install_line`).
pub fn install_line_here(command: &str, path: &str, home: &str, bca_bin: &str) -> String {
    crate::node_runtime::install_line(command, path, home, bca_bin, crate::node_runtime::platform().is_some())
}

/// Every agent in `agents_spec::AGENTS`, then the user's own from `<BCA_HOME>/agents.json`, with where each was
/// found in `path`. StepFun counts as installed when node is there and BC Agents' Pi runtime is set up; Qwen honours
/// `BCA_QWEN_BIN` as `bca qwen` does.
pub fn detect(path: &str) -> Vec<Found> {
    detect_with(path, &crate::user_agents::load().0)
}

pub fn detect_with(path: &str, users: &[crate::user_agents::UserAgent]) -> Vec<Found> {
    let mut found: Vec<Found> = crate::agents_spec::AGENTS
        .iter()
        .map(|spec| {
            let found = match spec.id {
                "stepfun" => find_program(path, spec.detect).filter(|_| crate::stepfun::runtime_path().is_file()),
                "qwen" => std::env::var_os("BCA_QWEN_BIN")
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .filter(|p| p.is_file())
                    .or_else(|| find_program(path, spec.detect)),
                _ => find_program(path, spec.detect),
            };
            Found {
                kind: spec.id.into(),
                name: spec.label.into(),
                path: found.map(|p| p.to_string_lossy().into_owned()),
                install_url: spec.install_url.into(),
                install_command: install_command(spec.id, spec.install_command),
                login_command: spec.login_command.map(Into::into),
                signed_in: None,
                source: crate::agents_spec::source(spec).into(),
                hooks: spec.hooks.name().into(),
                extra: spec.extra,
            }
        })
        .collect();
    found.extend(users.iter().map(|user| {
        let program = if user.command.starts_with('/') {
            Some(PathBuf::from(&user.command)).filter(|p| is_executable(p))
        } else {
            find_program(path, &[user.command.as_str()])
        };
        Found {
            kind: user.id.clone(),
            name: user.label.clone(),
            path: program.map(|p| p.to_string_lossy().into_owned()),
            install_url: user.install_url.clone().unwrap_or_default(),
            install_command: None,
            login_command: None,
            signed_in: None,
            source: "agents.json".into(),
            hooks: crate::agents_spec::Hooks::None.name().into(),
            extra: true,
        }
    }));
    found
}

/// Whether `kind` looks signed in, from a file or variable its CLI itself keeps: nothing is run and no secret is
/// read out (only whether the file is there, or for Claude whether `oauthAccount` is in its config). `None` for
/// agents without such a place (their sign-in lives in the keychain or their own store), so nothing is guessed.
/// `Some(false)` means only that none was found: the agent still offers to sign in when it starts.
///
/// - Claude Code: `oauthAccount` in `$CLAUDE_CONFIG_DIR/.claude.json` (default `~/.claude.json`), or `ANTHROPIC_API_KEY`.
/// - Codex: `$CODEX_HOME/auth.json` (default `~/.codex/auth.json`), written by `codex login`.
/// - Gemini CLI: `~/.gemini/oauth_creds.json`, or `GEMINI_API_KEY`.
pub fn signed_in(kind: &str, user_home: &Path, var: impl Fn(&str) -> Option<String>) -> Option<bool> {
    let set = |key: &str| var(key).is_some_and(|v| !v.is_empty());
    let dir = |key: &str, default: &str| var(key).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| user_home.join(default));
    match kind {
        "claude" => Some(
            set("ANTHROPIC_API_KEY")
                || std::fs::read_to_string(dir("CLAUDE_CONFIG_DIR", "").join(".claude.json"))
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .is_some_and(|v| v["oauthAccount"].is_object()),
        ),
        "codex" => Some(dir("CODEX_HOME", ".codex").join("auth.json").is_file()),
        "gemini" => Some(set("GEMINI_API_KEY") || user_home.join(".gemini/oauth_creds.json").is_file()),
        _ => None,
    }
}

pub const AGENTS_USAGE: &str = "用法: bca agents [--json]
  列出 BC Agents 认识的每个 Agent：在哪里找到（或 not installed）、是否已登录（yes / no / unknown）、
  状态怎么回报（hook 类型，或 none = 只看窗格是否在运行）、来源（built-in / plain / agents.json）。
  和桌面应用一样找：登录 shell 的 PATH、当前 PATH、常见安装目录（nvm、volta、bun…）；只看文件，不运行它们。
  自己的 Agent 写在 <BCA_HOME>/agents.json（桌面应用的是 ~/.bca/app/agents.json）：
    [{\"id\":\"mybot\",\"label\":\"My Bot\",\"command\":\"mybot\",\"args\":[\"--foo\"],\"install_url\":\"https://…\"}]
  写错的条目会被跳过，并在这里列出原因。";

pub const AGENTS_USAGE_EN: &str = "usage: bca agents [--json]
  lists every agent BC Agents knows: where it was found (or not installed), whether it is logged in (yes / no / unknown),
  how it reports status (hook type, or none = only whether its pane is running), and its source (built-in / plain / agents.json).
  Looks where the desktop app does: the login shell's PATH, the current PATH, common install folders (nvm, volta, bun…);
  it only looks at files and runs nothing.
  Your own agents go in <BCA_HOME>/agents.json (the desktop app's is ~/.bca/app/agents.json):
    [{\"id\":\"mybot\",\"label\":\"My Bot\",\"command\":\"mybot\",\"args\":[\"--foo\"],\"install_url\":\"https://…\"}]
  Malformed entries are skipped and listed here with the reason.";

/// The PATH `bca agents` looks in, as the app builds it: the login shell's (asked now; last saved answer if it
/// does not reply), the inherited one, then the usual install folders.
fn cli_path() -> String {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let user_home = var("HOME").unwrap_or_default();
    let shell = var("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let fresh = login_shell_path(&shell, Duration::from_secs(10))
        .or_else(|| std::fs::read_to_string(crate::agent::bca_home().join("shell-path")).ok().map(|s| s.trim().to_string()));
    merge_paths(&[fresh.as_deref().unwrap_or(""), &var("PATH").unwrap_or_default(), &fallback_dirs(&user_home).join(&crate::platform::PATH_SEP.to_string())])
}

/// `bca agents [--json]`.
pub fn cmd_agents(args: &[String]) -> Result<(), String> {
    let json = match args.first().map(String::as_str) {
        None => false,
        Some("--json") if args.len() == 1 => true,
        Some("-h" | "--help") => {
            println!("{}", crate::lang::tr(AGENTS_USAGE, AGENTS_USAGE_EN));
            return Ok(());
        }
        Some(other) => return Err(crate::trf!("bca agents 不认识 {other:?}。{}", "bca agents does not know {other:?}. {}", crate::lang::tr(AGENTS_USAGE, AGENTS_USAGE_EN))),
    };
    let file = crate::user_agents::path_in(&crate::agent::bca_home());
    let (users, warnings) = crate::user_agents::load_from(&file);
    let user_home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut agents = detect_with(&cli_path(), &users);
    for agent in agents.iter_mut().filter(|a| a.path.is_some()) {
        agent.signed_in = signed_in(&agent.kind, &user_home, |key| std::env::var(key).ok());
    }
    if json {
        let out = serde_json::json!({ "agents": agents, "agents_json": file, "warnings": warnings });
        println!("{}", serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?);
        return Ok(());
    }
    print!("{}", agents_table(&agents));
    let shown = if file.is_file() {
        crate::trf!("{}（{} 个）", "{} ({})", file.display(), users.len())
    } else {
        crate::trf!("{}（没有这个文件）", "{} (no such file)", file.display())
    };
    println!("{}", crate::trf!("\n自己的 Agent：{shown}", "\nYour own agents: {shown}"));
    for warning in &warnings {
        eprintln!("bca: {warning}");
    }
    Ok(())
}

/// One line per agent: label, path or not installed, signed in, status reporting, source; in the CLI's language.
pub fn agents_table(agents: &[Found]) -> String {
    agents_table_in(agents, crate::lang::english())
}

/// `agents_table` in English or Chinese. Hook types and sources (`claude-settings`, `built-in`, `agents.json`) are
/// names, as in `--json` and the usage text, so they stay as they are.
pub fn agents_table_in(agents: &[Found], english: bool) -> String {
    let tr = |zh: &'static str, en: &'static str| if english { en } else { zh };
    let rows: Vec<[String; 5]> = agents
        .iter()
        .map(|a| {
            let signed = match a.signed_in {
                Some(true) => tr("是", "yes"),
                Some(false) => tr("否", "no"),
                None => tr("不确定", "unknown"),
            };
            [
                a.name.clone(),
                a.path.clone().unwrap_or_else(|| tr("未安装", "not installed").into()),
                format!("{}{signed}", tr("已登录：", "signed in: ")),
                format!("{}{}", tr("状态：", "status: "), a.hooks),
                a.source.clone(),
            ]
        })
        .collect();
    // Columns on screen: a Chinese character takes two.
    let cols = |s: &str| ratatui::text::Span::raw(s).width();
    let width = |i: usize| rows.iter().map(|r| cols(&r[i])).max().unwrap_or(0);
    let widths = [width(0), width(1), width(2), width(3)];
    let mut out = String::new();
    for r in &rows {
        for (i, w) in widths.iter().enumerate() {
            out.push_str(&r[i]);
            out.push_str(&" ".repeat(w - cols(&r[i]) + 2));
        }
        out.push_str(&r[4]);
        out.push('\n');
    }
    out
}

/// The PATH sessions the app starts are given; `None` until the app sets it (then tmux's own environment is used).
static AGENT_PATH: RwLock<Option<String>> = RwLock::new(None);

/// Orca's tmux stand-in folder is left out, as when the tmux server starts (`tmux::server_env_changes`).
pub fn set_agent_path(path: &str) {
    *AGENT_PATH.write().unwrap_or_else(|e| e.into_inner()) = Some(crate::tmux::without_orca_bin(path));
}

pub fn agent_path() -> Option<String> {
    AGENT_PATH.read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn sign_in_is_read_only_from_the_files_each_cli_keeps() {
        let home = std::env::temp_dir().join(format!("bca-signin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let none = |_: &str| None;
        assert_eq!(signed_in("claude", &home, none), Some(false));
        assert_eq!(signed_in("codex", &home, none), Some(false));
        assert_eq!(signed_in("gemini", &home, none), Some(false));
        // Agents whose sign-in is not in a known file are not guessed.
        for kind in ["kimi", "codebuddy", "qwen", "opencode", "pi", "antigravity", "stepfun", "terminal"] {
            assert_eq!(signed_in(kind, &home, none), None, "{kind}");
        }
        // Claude's config without an account (first run, or signed out) is not signed in.
        std::fs::write(home.join(".claude.json"), r#"{"numStartups": 3}"#).unwrap();
        assert_eq!(signed_in("claude", &home, none), Some(false));
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount": {"emailAddress": "x"}}"#).unwrap();
        assert_eq!(signed_in("claude", &home, none), Some(true));
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex/auth.json"), "{}").unwrap();
        assert_eq!(signed_in("codex", &home, none), Some(true));
        std::fs::create_dir_all(home.join(".gemini")).unwrap();
        std::fs::write(home.join(".gemini/oauth_creds.json"), "{}").unwrap();
        assert_eq!(signed_in("gemini", &home, none), Some(true));
        // The variables that move or replace those files.
        let elsewhere = home.join("elsewhere");
        let moved = |key: &str| (key == "CODEX_HOME" || key == "CLAUDE_CONFIG_DIR").then(|| elsewhere.to_string_lossy().into_owned());
        assert_eq!(signed_in("codex", &home, moved), Some(false));
        assert_eq!(signed_in("claude", &home, moved), Some(false));
        let keyed = |key: &str| (key == "ANTHROPIC_API_KEY" || key == "CLAUDE_CONFIG_DIR").then(|| if key == "ANTHROPIC_API_KEY" { "k".to_string() } else { elsewhere.to_string_lossy().into_owned() });
        assert_eq!(signed_in("claude", &home, keyed), Some(true));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn npm_installs_go_to_the_user_prefix_when_the_global_folder_is_not_writable() {
        let codex = "npm install -g @openai/codex";
        assert_eq!(install_line(codex, true), codex);
        assert_eq!(install_line(codex, false), "npm install -g --prefix ~/.npm-global @openai/codex");
        let script = "curl -fsSL https://claude.ai/install.sh | bash";
        assert_eq!(install_line(script, false), script);
        // Where the user prefix lands is one of the folders detection and sessions look in.
        assert!(fallback_dirs("/Users/e").contains(&"/Users/e/.npm-global/bin".to_string()));
        assert!(fallback_dirs("/Users/e").contains(&"/Users/e/.local/bin".to_string()));
    }

    #[test]
    fn the_npm_prefix_is_the_variable_then_npmrc_then_the_folder_above_npm() {
        let home = std::env::temp_dir().join(format!("bca-npmprefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let h = home.to_string_lossy().into_owned();
        let none = |_: &str| None;
        let npm = Path::new("/usr/local/bin/npm");
        assert_eq!(npm_global_prefix(npm, &h, none), Some(PathBuf::from("/usr/local")));
        std::fs::write(home.join(".npmrc"), "fund=false\nprefix = ~/.npm-global\n").unwrap();
        assert_eq!(npm_global_prefix(npm, &h, none), Some(home.join(".npm-global")));
        let set = |k: &str| (k == "NPM_CONFIG_PREFIX").then(|| "/opt/n".to_string());
        assert_eq!(npm_global_prefix(npm, &h, set), Some(PathBuf::from("/opt/n")));
        // A root-owned prefix, as /usr/local is after the nodejs.org installer.
        assert!(!npm_prefix_writable(Path::new("/usr")));
        // A folder that is not there yet counts by the nearest one above it.
        assert!(npm_prefix_writable(&home.join("not-yet")));
        let locked = home.join("locked");
        std::fs::create_dir_all(locked.join("lib/node_modules")).unwrap();
        std::fs::create_dir_all(locked.join("bin")).unwrap();
        assert!(npm_prefix_writable(&locked));
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(locked.join("lib/node_modules"), std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!npm_prefix_writable(&locked));
        std::fs::set_permissions(locked.join("lib/node_modules"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn detect_carries_the_install_and_sign_in_commands_from_the_table() {
        let found = detect("/nonexistent-bca-path");
        let claude = found.iter().find(|f| f.kind == "claude").unwrap();
        assert_eq!(claude.path, None);
        assert_eq!(claude.install_command.as_deref(), Some("curl -fsSL https://claude.ai/install.sh | bash"));
        assert_eq!(claude.login_command.as_deref(), Some("claude auth login"));
        assert_eq!(claude.signed_in, None);
        let kimi = found.iter().find(|f| f.kind == "kimi").unwrap();
        assert_eq!((kimi.install_command.as_deref(), kimi.login_command.as_deref()), (None, None));
    }

    #[test]
    fn the_path_is_read_between_the_markers_whatever_the_rc_files_print() {
        let out = format!("Welcome!\n{START}/a/bin:/usr/bin{END}\nbye");
        assert_eq!(parse_shell_output(&out).as_deref(), Some("/a/bin:/usr/bin"));
        assert_eq!(parse_shell_output("no markers"), None);
        assert_eq!(parse_shell_output(&format!("{START}{END}")), None);
    }

    #[test]
    fn merged_paths_keep_the_first_place_of_each_folder() {
        assert_eq!(merge_paths(&["/a:/b", "", "/b:/c::/a"]), "/a:/b:/c");
    }

    #[test]
    fn a_login_shell_answers_with_its_path_and_a_hung_one_is_given_up() {
        let path = login_shell_path("/bin/sh", Duration::from_secs(10)).expect("sh prints its PATH");
        assert!(path.contains('/'), "{path}");
        assert_eq!(login_shell_path("/nonexistent/shell", Duration::from_secs(1)), None);

        use std::os::unix::fs::PermissionsExt;
        let hung = std::env::temp_dir().join(format!("bca-hung-shell-{}", std::process::id()));
        std::fs::write(&hung, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&hung, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = Instant::now();
        assert_eq!(login_shell_path(&hung.to_string_lossy(), Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        std::fs::remove_file(&hung).unwrap();
    }

    #[test]
    fn a_shell_that_prints_more_than_a_pipe_holds_still_answers() {
        use std::os::unix::fs::PermissionsExt;
        let chatty = std::env::temp_dir().join(format!("bca-chatty-shell-{}", std::process::id()));
        // 256 KiB of rc-file noise on each stream before the PATH, far past any pipe buffer.
        std::fs::write(&chatty, format!("#!/bin/sh\nhead -c 262144 /dev/zero | tr '\\0' x >&2\nhead -c 262144 /dev/zero | tr '\\0' x\nprintf '%s' '{START}/chatty/bin{END}'\n")).unwrap();
        std::fs::set_permissions(&chatty, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = Instant::now();
        assert_eq!(login_shell_path(&chatty.to_string_lossy(), Duration::from_secs(5)).as_deref(), Some("/chatty/bin"));
        assert!(started.elapsed() < Duration::from_secs(4));
        std::fs::remove_file(&chatty).unwrap();
    }

    #[test]
    fn programs_are_found_only_as_executable_files_in_order() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("bca-clis-{}", std::process::id()));
        let (first, second) = (root.join("first"), root.join("second"));
        for dir in [&first, &second] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(first.join("codex"), "").unwrap(); // not executable
        std::fs::create_dir_all(first.join("claude")).unwrap(); // a folder
        for (dir, name) in [(&second, "codex"), (&second, "claude"), (&second, "agy"), (&first, "gemini"), (&first, "opencode"), (&second, "pi")] {
            let p = dir.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", first.display(), second.display());
        assert_eq!(find_program(&path, &["codex"]), Some(second.join("codex")));
        let found = detect_with(&path, &[]);
        let path_of = |kind: &str| found.iter().find(|f| f.kind == kind).unwrap().path.clone();
        assert_eq!(path_of("claude"), Some(second.join("claude").to_string_lossy().into_owned()));
        assert_eq!(path_of("antigravity"), Some(second.join("agy").to_string_lossy().into_owned()));
        assert_eq!(path_of("gemini"), Some(first.join("gemini").to_string_lossy().into_owned()));
        assert_eq!(path_of("opencode"), Some(first.join("opencode").to_string_lossy().into_owned()));
        assert_eq!(path_of("pi"), Some(second.join("pi").to_string_lossy().into_owned()));
        assert_eq!(path_of("kimi"), None);
        let order: Vec<&str> = found.iter().map(|f| f.kind.as_str()).collect();
        assert_eq!(order, [
            "claude", "codex", "codebuddy", "kimi", "antigravity", "stepfun", "qwen", "opencode", "pi", "gemini",
            "aider", "goose", "amp", "cursor-agent", "droid", "copilot", "crush",
        ]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_agents_table_has_one_aligned_line_per_agent() {
        let mut found = detect_with("/nonexistent-bca-path", &[]);
        found[0].path = Some("/bin/claude".into());
        found[0].signed_in = Some(true);
        let table = agents_table_in(&found[..2], true);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("Claude  /bin/claude    signed in: yes      status: claude-settings  built-in"), "{table}");
        assert!(lines[1].starts_with("Codex   not installed  signed in: unknown  status: codex"), "{table}");
        // In Chinese the words follow the language (as the footer does); names stay, and columns line up on screen.
        let table = agents_table_in(&found[..2], false);
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[0].starts_with("Claude  /bin/claude  已登录：是      状态：claude-settings  built-in"), "{table}");
        assert!(lines[1].starts_with("Codex   未安装       已登录：不确定  状态：codex"), "{table}");
        assert_eq!(agents_table(&found[..2]), table, "unit tests speak Chinese");
    }

    #[test]
    fn extra_and_user_agents_are_found_the_same_way_and_marked_extra() {
        use crate::user_agents::UserAgent;
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("bca-clis-extra-{}", std::process::id()));
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for name in ["aider", "mybot", "elsewhere"] {
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let user = |id: &str, command: String| UserAgent { id: id.into(), label: id.to_uppercase(), command, args: vec![], install_url: None };
        let users = [
            user("mybot", "mybot".into()),
            user("byPath", bin.join("elsewhere").to_string_lossy().into_owned()),
            user("gone", "not-installed-here".into()),
            user("gone2", "/no/such/program".into()),
        ];
        let found = detect_with(&bin.to_string_lossy(), &users);
        let get = |kind: &str| found.iter().find(|f| f.kind == kind).unwrap();
        assert_eq!(get("aider").path, Some(bin.join("aider").to_string_lossy().into_owned()));
        assert_eq!((get("aider").source.as_str(), get("aider").hooks.as_str(), get("aider").extra), ("plain", "none", true));
        assert_eq!((get("gemini").source.as_str(), get("gemini").extra), ("plain", false));
        assert_eq!((get("claude").source.as_str(), get("claude").hooks.as_str(), get("claude").extra), ("built-in", "claude-settings", false));
        assert_eq!(get("droid").path, None);
        let mybot = get("mybot");
        assert_eq!((mybot.name.as_str(), mybot.source.as_str(), mybot.extra), ("MYBOT", "agents.json", true));
        assert_eq!(mybot.path, Some(bin.join("mybot").to_string_lossy().into_owned()));
        assert_eq!(get("byPath").path, Some(bin.join("elsewhere").to_string_lossy().into_owned()));
        assert_eq!((get("gone").path.clone(), get("gone2").path.clone()), (None, None));
        // The user's own come after the table, in file order.
        let tail: Vec<&str> = found.iter().rev().take(4).rev().map(|f| f.kind.as_str()).collect();
        assert_eq!(tail, ["mybot", "byPath", "gone", "gone2"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_bca_cli_is_the_override_then_the_bundled_one_then_cargo_then_path() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("bca-resolve-{}", std::process::id()));
        let home = root.join("home");
        let (over, bundled, cargo, on_path) = (root.join("over/bca"), root.join("app/bin/bca"), home.join(".cargo/bin/bca"), root.join("path/bca"));
        let exe = |p: &Path| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let (h, path) = (home.to_string_lossy().into_owned(), root.join("path").to_string_lossy().into_owned());
        let s = |p: &Path| Some(p.to_string_lossy().into_owned());
        let resolve = |explicit: Option<&str>| resolve_bca(explicit, Some(&bundled), &h, &path);

        // Nothing installed anywhere: no CLI, whatever the override names.
        assert_eq!(resolve(None), None);
        assert_eq!(resolve(Some("/no/such/bca")), None);
        exe(&on_path);
        assert_eq!(resolve(None), s(&on_path));
        exe(&cargo);
        assert_eq!(resolve(None), s(&cargo));
        exe(&bundled);
        assert_eq!(resolve(None), s(&bundled));
        assert_eq!(resolve(Some("")), s(&bundled));
        // An override that does not run is skipped; one that does wins; a bare name is looked up on PATH.
        assert_eq!(resolve(Some(&over.to_string_lossy())), s(&bundled));
        exe(&over);
        assert_eq!(resolve(Some(&over.to_string_lossy())), s(&over));
        assert_eq!(resolve(Some("bca")), s(&on_path));
        // A file that is not executable does not count.
        std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(resolve(None), s(&cargo));
        assert!(bca_usable(&cargo.to_string_lossy()));
        assert!(!bca_usable(&bundled.to_string_lossy()));
        assert!(!bca_usable("/no/such/bca"));
        assert!(!bca_usable(""));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nvm_versions_come_newest_first() {
        let root = std::env::temp_dir().join(format!("bca-nvm-{}", std::process::id()));
        for v in ["v9.0.0", "v22.11.0", "v20.18.1"] {
            std::fs::create_dir_all(root.join(".nvm/versions/node").join(v).join("bin")).unwrap();
        }
        let home = root.to_string_lossy().into_owned();
        let nvm: Vec<String> = fallback_dirs(&home).into_iter().filter(|d| d.contains(".nvm")).collect();
        let names: Vec<&str> = nvm.iter().map(|d| d.rsplit('/').nth(1).unwrap()).collect();
        assert_eq!(names, ["v22.11.0", "v20.18.1", "v9.0.0"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
