//! Command implementations: new, ls, jump, opening the workbench.

use crate::platform::Canonical;
use crate::actions::{self, Action};
use crate::agent::{self, Agent, Kind, Res, now_secs, bca_home};
use crate::launch::{OPENCODE_PLUGIN, PI_EXTENSION, agent_command_with, antigravity_config, claude_hooks_json, codebuddy_hooks_json, kimi_config, status_script};
use crate::menu::record_recent;
use crate::status::{Status, format_age};
use crate::tabs::tally_text;
use crate::tmux::{SESSION, SIDEBAR_WIDTH, Tmux, sidebar_command};
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub struct NewArgs {
    pub agent: String,
    pub dir: Option<String>,
    pub focus: bool,
    pub extra: Vec<String>,
    /// Where it works: a worktree of its own (the default; `--worktree`), or the folder itself (`--here`).
    pub place: crate::branch::Place,
}


pub const NEW_USAGE: &str = "usage: bca new <agent> [dir] [--focus] [--here | --worktree | --isolated] [--task <name>] [-- extra args...]
  <agent>        claude, codex or any command name
  [dir]          defaults to the current directory
  --focus        switch to it once it is up
  --worktree     in a Git project, work in a worktree and branch of its own (the default):
                 <repo>-wt/<task>-<agent> on bca/<task>/<agent>, from the project's current commit
  --here         work in [dir] itself
  --isolated     in a locked-down Docker container that sees only a clone of its own of the project
                 (docs/ISOLATION.md); started in the desktop app, which must be running
  --task <name>  the task its worktree and branch are named after (and the goal of its task note)
  --             arguments after it go to the agent as they are";

fn new_usage() -> &'static str {
    NEW_USAGE
}

/// `Ok(None)` means the user asked for the usage (-h / --help): the caller prints [`NEW_USAGE`] and starts nothing.
pub fn parse_new(args: &[String]) -> Res<Option<NewArgs>> {
    let mut positional: Vec<String> = Vec::new();
    let mut focus = false;
    let mut extra = Vec::new();
    let mut here = false;
    let mut isolated = false;
    let mut task = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--" => {
                extra.extend(iter.by_ref().cloned());
            }
            "--focus" => focus = true,
            "--here" => here = true,
            "--isolated" => isolated = true,
            "--worktree" => here = false,
            "--task" => task = Some(iter.next().filter(|t| !t.trim().is_empty()).ok_or("--task needs a name")?.clone()),
            "-h" | "--help" => return Ok(None),
            // An unknown option is never an agent name or folder, or it would start a session like help-<folder>
            a if a.starts_with('-') && a.len() > 1 => {
                return Err(format!("bca new does not know the option {a:?}; put arguments for the agent after --\n{}", new_usage()));
            }
            _ => positional.push(arg.clone()),
        }
    }
    let mut positional = positional.into_iter();
    let agent = positional.next().filter(|a| !a.is_empty()).ok_or(new_usage())?;
    let dir = positional.next().filter(|d| !d.is_empty());
    if let Some(extra_arg) = positional.next() {
        return Err(format!("Extra argument {extra_arg:?}; put extra arguments after --"));
    }
    if isolated && here {
        return Err("--isolated works in a clone of its own; it cannot be combined with --here".into());
    }
    let place = if isolated {
        crate::branch::Place::Isolated { task }
    } else if here {
        crate::branch::Place::Here
    } else {
        crate::branch::Place::Worktree { task }
    };
    Ok(Some(NewArgs { agent, dir, focus, extra, place }))
}

/// A relative path is resolved against the current folder and `~/` is expanded; a missing one is an error.
fn resolve_dir(dir: Option<&str>) -> Res<PathBuf> {
    let cwd = std::env::current_dir().map_err(|e| format!("Cannot get the current directory: {e}"))?;
    let raw = match dir {
        None => return Ok(cwd),
        Some(d) => d,
    };
    let expanded = match raw.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(raw),
    };
    let full = cwd.join(expanded);
    let canonical = full.canonical().map_err(|e| format!("Directory {} is not usable: {e}", full.display()))?;
    if canonical.is_dir() { Ok(canonical) } else { Err(format!("{} is not a directory", canonical.display())) }
}

pub fn bca_exe() -> Res<PathBuf> {
    std::env::current_exe().and_then(|p| p.canonical()).map_err(|e| format!("Cannot find bca's own path: {e}"))
}

/// `path` as a shell in `dir` reads it: an empty entry is `dir` itself, a relative one is under `dir`. The new pane
/// starts in the project folder, so that is where its PATH's relative entries point.
fn path_in_dir(path: &str, dir: &std::path::Path) -> String {
    path.split(crate::platform::PATH_SEP).map(|entry| {
        if entry.is_empty() { dir.to_string_lossy().into_owned() }
        else if entry.starts_with('/') || std::path::Path::new(entry).is_absolute() { entry.to_string() }
        else { dir.join(entry).to_string_lossy().into_owned() }
    }).collect::<Vec<_>>().join(&crate::platform::PATH_SEP.to_string())
}

/// Why `bca new <command>` cannot start: the program the launch would run (`launch::launched`, what
/// `agent_command_with` builds from) is not on `env.path` (the PATH `bca new` gives the new pane), or StepFun's
/// runtime (`env.stepfun_runtime`, else its default place) is not set up. Says which command was not found and how to install it (the agent table's one-line installer and
/// install page, an agents.json entry's `install_url`), so nothing is created for an agent that would exit at once.
/// A courtesy, not a gate: `None` whenever the launch might work.
pub fn missing_agent(command: &str, dir: &std::path::Path, env: &PaneEnv, user_home: &str, users: &[crate::user_agents::UserAgent]) -> Option<String> {
    use crate::agents_spec::Launch;
    use crate::clis::{find_program, is_executable};
    use crate::launch::Launched;
    let row = |spec: &'static crate::agents_spec::AgentSpec| (spec.label.to_string(), crate::clis::install_command(spec.id, spec.install_command), Some(spec.install_url.to_string()));
    let (programs, (label, install, url)): (Vec<String>, _) = match crate::launch::launched(Kind::of_command(command), command, Some(users)) {
        Launched::Shell => return None,
        Launched::Table(spec) if spec.launch == Launch::Bca => match spec.id {
            "stepfun" => {
                let runtime = Some(&env.stepfun_runtime).filter(|r| !r.is_empty()).map(std::path::PathBuf::from)
                    .unwrap_or_else(crate::stepfun::default_runtime_path);
                if let Some(problem) = crate::stepfun::runtime_problem(&runtime) {
                    let mut text = format!("{problem}. No conversation was started.");
                    // The default location is the one the table's install fills; a runtime set elsewhere is the person's.
                    if let Some(install) = crate::clis::install_command(spec.id, spec.install_command).filter(|_| env.stepfun_runtime.is_empty()) {
                        let bca_bin = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "bca".into());
                        let line = crate::clis::install_line_here(&install, &path_in_dir(&env.path, dir), user_home, &bca_bin);
                        text.push_str(&format!("\nInstall it by running this in a terminal:\n  {line}"));
                    }
                    return Some(text);
                }
                (vec!["node".into()], row(spec))
            }
            // `bca qwen` runs `BCA_QWEN_BIN` (a path or a name) when set, else `qwen`; the pane gets the same value.
            "qwen" => (vec![if env.qwen_bin.is_empty() { "qwen".into() } else { env.qwen_bin.clone() }], row(spec)),
            _ => return None,
        },
        Launched::Table(spec) => (vec![spec.commands[0].to_string()], row(spec)),
        Launched::Plain(program, _) => {
            let user = users.iter().find(|u| u.id == command);
            let table = crate::agents_spec::of_command(command).filter(|s| s.kind == Kind::Other);
            let label = user.map(|u| u.label.clone()).or(table.map(|s| s.label.to_string())).unwrap_or_else(|| program.clone());
            let install = table.and_then(|s| crate::clis::install_command(s.id, s.install_command));
            let url = user.and_then(|u| u.install_url.clone()).or(table.map(|s| s.install_url.to_string()));
            (vec![program], (label, install, url))
        }
    };
    let path = env.path.as_str();
    let resolves = |program: &str| {
        if program.contains('/') {
            is_executable(&dir.join(program))
        } else {
            find_program(&path_in_dir(path, dir), &[program]).is_some()
        }
    };
    if programs.iter().any(|p| resolves(p)) {
        return None;
    }
    let program = &programs[0];
    let install_path = path_in_dir(path, dir);
    let bca_bin = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "bca".into());
    let install = install.map(|c| (crate::clis::install_line_here(&c, &install_path, user_home, &bca_bin), c));
    let url = url.filter(|u| !u.is_empty());
    let mut text = if &label == program {
        format!("The {program} command was not found; no conversation was started.")
    } else {
        format!("The {program} command was not found: {label} may not be installed (or is not on your PATH). No conversation was started.")
    };
    match (&install, &url) {
        (Some((line, table)), _) => {
            text.push_str(&format!("\nInstall it by running this in a terminal, then run bca new {command} again:\n  {line}"));
            // npm's global folder is not this user's: it goes to the per-user prefix, whose bin is not on PATH yet.
            // (BC Agents' own prefix needs no export: `bca new` adds it to the pane's PATH.)
            if line != table && line.contains(&format!("--prefix {}", crate::clis::USER_NPM_PREFIX)) {
                let bin = crate::clis::USER_NPM_PREFIX.replacen('~', "$HOME", 1);
                text.push_str(&format!("\n  export PATH=\"{bin}/bin:$PATH\"\n(It installs into {}; the second line lets this terminal find it. Add that line to ~/.zshrc too, so later terminals do.)", crate::clis::USER_NPM_PREFIX));
            }
        }
        (None, Some(url)) => text.push_str(&format!("\nInstall it as its guide says, then run bca new {command} again: {url}")),
        (None, None) => text.push_str("\nCheck the command's spelling; bca agents lists the agents found on this Mac."),
    }
    if let (Some(_), Some(url)) = (&install, &url) {
        text.push_str(&format!("\nInstall guide: {url}"));
    }
    Some(text)
}

/// What `bca new` sets in the new pane, and checks against, so it runs exactly what was checked: this shell's PATH
/// (without Orca's stand-in folder, as the server is started) and the launchers' overrides (empty when unset, which
/// they ignore). A relative override path is made absolute from the project folder, where the pane starts.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PaneEnv {
    pub path: String,
    pub qwen_bin: String,
    pub stepfun_runtime: String,
}

impl PaneEnv {
    pub fn for_project(dir: &std::path::Path, var: impl Fn(&str) -> String) -> PaneEnv {
        // A name (`qwen-private`) is looked up on PATH; anything with a `/` is a path, read from the project.
        let in_project = |value: String| {
            if value.contains('/') && !value.starts_with('/') { dir.join(value).to_string_lossy().into_owned() } else { value }
        };
        let runtime = var("BCA_STEPFUN_RUNTIME");
        let runtime = if runtime.is_empty() || runtime.starts_with('/') { runtime } else { dir.join(runtime).to_string_lossy().into_owned() };
        // BC Agents' own Node and the agents installed with it come after everything on this shell's PATH.
        let path = crate::node_runtime::with_managed(&crate::tmux::without_orca_bin(&var("PATH")), &var("HOME"));
        PaneEnv { path, qwen_bin: in_project(var("BCA_QWEN_BIN")), stepfun_runtime: runtime }
    }

    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![("PATH", self.path.clone()), ("BCA_QWEN_BIN", self.qwen_bin.clone()), ("BCA_STEPFUN_RUNTIME", self.stepfun_runtime.clone())]
    }
}

pub fn cmd_new(args: &[String]) -> Res<()> {
    let Some(parsed) = parse_new(args)? else {
        println!("{}", new_usage());
        return Ok(());
    };
    let dir = resolve_dir(parsed.dir.as_deref())?;
    if matches!(parsed.place, crate::branch::Place::Isolated { .. }) {
        // Always the desktop app's (`main::choose_home`): it takes in the container's hook events. The agent runs
        // in the image, so whether it is installed here does not matter.
        let cfg = crate::app_session::cli_config();
        let name = crate::app_session::create_agent_placed(&cfg, &parsed.agent, &dir.to_string_lossy(), None, None, &parsed.extra, &parsed.place)?;
        let p = crate::sandbox::load(&cfg.home, &name).ok_or("the isolated placement was not saved")?;
        println!("Started {name} isolated in container {}, working in its own clone {} on branch {}; open it in the BC Agents window.", p.container(), p.clone.display(), p.branch);
        return Ok(());
    }
    let tmux = Tmux::from_env();
    let in_app = crate::app_session::is_app_server(&tmux);
    // An agent that is not installed would exit at once and leave an exited entry behind: say how to install it
    // instead, before anything is written (even the permissions settled below). The pane is given this shell's PATH
    // (`PaneEnv`), whatever the running server's is, so the check and the launch agree. Inside the app, the app's
    // own PATH and checks apply.
    let users = crate::user_agents::load().0;
    let pane_env = PaneEnv::for_project(&dir, |k| std::env::var(k).unwrap_or_default());
    if !in_app {
        let user_home = std::env::var("HOME").unwrap_or_default();
        if let Some(missing) = missing_agent(&parsed.agent, &dir, &pane_env, &user_home, &users) {
            return Err(missing);
        }
    }
    // Read before anything is written into BCA_HOME: a home this version has not seen is judged by what is in it.
    let perms = crate::launch::permissions();
    if in_app {
        // Run from inside the desktop app (an agent starting another): the conversation gets its own session, as
        // the app makes them, so the app can open it. The workbench layout here left it unopenable.
        let cfg = crate::app_session::cli_config();
        let name = crate::app_session::create_agent_placed(&cfg, &parsed.agent, &dir.to_string_lossy(), None, None, &parsed.extra, &parsed.place)?;
        println!("Started {name}; open it in the BC Agents window.");
        return Ok(());
    }
    let bca = bca_exe()?;
    let bca_str = bca.to_string_lossy().to_string();
    let caller_cwd = std::env::current_dir().unwrap_or_else(|_| dir.clone());

    let kind = Kind::of_command(&parsed.agent);
    let settings_path = write_claude_hooks(kind, &bca_str)?;
    let now = now_secs();
    let (mut record, launching) = agent::reserve(&[], &parsed.agent, &dir, |name| Agent {
        name,
        kind,
        command: parsed.agent.clone(),
        cwd: dir.to_string_lossy().to_string(),
        created_at: now,
        status: Status::Starting,
        status_since: now,
        window_id: None,
        pane_id: None,
        session_id: None,
        last_message: None, waiting_for: None, approval: None,
        model: None,
        effort: None,
        label: None, prompted: Some(false), turn_done: false, rev: 0,
    })?;
    let placed = crate::app_session::place_record(&mut record, &parsed.place)?;
    let unplace = || {
        if let Some(placed) = &placed {
            crate::branch::unplace(placed);
        }
    };
    let name = record.name.clone();
    let memory = crate::mcp::for_dir(&record.cwd);
    let launch = agent_command_with(kind, &parsed.agent, &bca_str, &settings_path, &parsed.extra, perms, Some(&users), memory.as_ref());
    // After the name's `Launch` (lock order in `agent::Launch`), from the look at the server through the new
    // pane's record or its rollback; see `Tmux::start_lock`.
    let starting = match tmux.start_lock().and_then(|lock| tmux.ensure_session(&caller_cwd, &bca).map(|()| lock)) {
        Ok(lock) => lock,
        Err(e) => {
            agent::release(&record)?;
            unplace();
            return Err(e);
        }
    };
    let window_id = match open_agent_window(&tmux, &bca_str, &record, &launch, &pane_env.pairs()) {
        Ok((window_id, _)) => window_id,
        Err(e) => {
            agent::release(&record)?;
            unplace();
            return Err(e);
        }
    };
    drop((starting, launching));
    if let Some(placed) = &placed {
        println!("{name} works in its own worktree {} on branch {}.", placed.root.display(), placed.branch);
    }
    if let Err(e) = record_recent(&dir.to_string_lossy()) {
        eprintln!("bca: could not record the recent directory: {e}");
    }

    if parsed.focus {
        tmux.run(["select-window", "-t", &window_id])?;
    } else {
        println!("Started {name}. Run bca to open the workbench.");
    }
    Ok(())
}

/// The file that carries `kind`'s status hooks: BC Agents' own under `BCA_HOME`, or for Kimi and Antigravity the
/// user's own config, which gets BC Agents' entries added. Every kind without its own file shares Claude's path.
pub(crate) fn agent_hook_path(kind: Kind) -> PathBuf {
    let user = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    match kind {
        Kind::Kimi => std::env::var_os("KIMI_CODE_HOME").filter(|d| !d.is_empty())
            .map(PathBuf::from).unwrap_or_else(|| user.join(".kimi-code")).join("config.toml"),
        Kind::Antigravity => user.join(".gemini/config/hooks.json"),
        Kind::CodeBuddy => bca_home().join("codebuddy-hooks.json"),
        Kind::OpenCode => bca_home().join("opencode/bca-status.js"),
        Kind::Pi => bca_home().join("pi/bca-status.mjs"),
        _ => bca_home().join("claude-hooks.json"),
    }
}

/// Claude's hooks file (rewritten before every start, fixed content); returns its path. Other kinds do not use
/// it, but still get the path. Claude and CodeBuddy each get their own hooks file (the app adds a statusLine to
/// Claude's, which CodeBuddy cannot use). opencode's plugin and Pi's extension are written under `BCA_HOME`, and that
/// file is returned. Kimi's hooks go into the user's own `~/.kimi-code/config.toml` (see `launch::kimi_config`),
/// and that path is returned.
pub fn write_claude_hooks(kind: Kind, bca: &str) -> Res<String> {
    let text = match kind {
        Kind::CodeBuddy => Some(pretty(&codebuddy_hooks_json(bca))?),
        Kind::Claude => Some(pretty(&claude_hooks_json(bca))?),
        Kind::Kimi => return install_kimi_hooks(bca),
        Kind::Antigravity => return install_antigravity_hooks(bca),
        Kind::OpenCode => return write_status_script(kind, OPENCODE_PLUGIN, bca),
        Kind::Pi => return write_status_script(kind, PI_EXTENSION, bca),
        _ => None,
    };
    let path = agent_hook_path(kind);
    if let Some(text) = text {
        // Whole or not at all: several launches at once rewrite it while another reads it (`statusline::install`),
        // and a half-written file read as "not valid JSON" failed that launch.
        crate::app_session::write_atomic(&path, &text)?;
    }
    Ok(path.to_string_lossy().to_string())
}

/// opencode's plugin and Pi's extension live under `BCA_HOME`, rewritten at every start with this bca's path.
/// Written whole (temporary file, then rename) since other sessions may be loading it.
fn write_status_script(kind: Kind, template: &str, bca: &str) -> Res<String> {
    let path = agent_hook_path(kind);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
    }
    crate::app_session::write_atomic(&path, &status_script(template, bca))?;
    Ok(path.to_string_lossy().to_string())
}

fn pretty(value: &serde_json::Value) -> Res<String> {
    serde_json::to_string_pretty(value).map_err(|e| e.to_string())
}

fn install_antigravity_hooks(bca: &str) -> Res<String> {
    let path = agent_hook_path(Kind::Antigravity);
    let dir = path.parent().expect("hooks.json has a parent");
    let user = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Reading {} failed: {e}", path.display())),
    };
    if let Some(text) = antigravity_config(&user, bca)? {
        std::fs::create_dir_all(dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
        keep_first_backup(&dir.join("hooks.json.before-bca"), &user, &path)?;
        crate::app_session::write_atomic(&path, &text)
            .map_err(|e| format!("Writing {} failed: {e}", path.display()))?;
    }
    Ok(path.to_string_lossy().to_string())
}

/// The user's own file as it was before BC Agents first changed it, kept once: created only if there is none yet
/// (`create_new`), so two launches at once cannot both write it; a failed write removes it, so no half copy stays.
fn keep_first_backup(backup: &std::path::Path, user: &str, of: &std::path::Path) -> Res<()> {
    use std::io::Write;
    if user.is_empty() {
        return Ok(());
    }
    let failed = |e: std::io::Error| format!("Backing up {} failed: {e}", of.display());
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(backup) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(failed(e)),
    };
    file.write_all(user.as_bytes()).inspect_err(|_| { let _ = std::fs::remove_file(backup); }).map_err(failed)
}

/// `<KIMI_CODE_HOME or ~/.kimi-code>/config.toml` gets BC Agents' hooks, written only when they are missing or point at
/// another bca. The first time, the file as it was is kept beside it as `config.toml.before-bca`.
fn install_kimi_hooks(bca: &str) -> Res<String> {
    let path = agent_hook_path(Kind::Kimi);
    let dir = path.parent().expect("config.toml has a parent");
    let shown = path.display();
    // Empty when Kimi has never been set up; it then says no model is set.
    let user = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Reading {shown} failed: {e}")),
    };
    if let Some(text) = kimi_config(&user, bca)? {
        std::fs::create_dir_all(dir).map_err(|e| format!("Creating {} failed: {e}", dir.display()))?;
        keep_first_backup(&dir.join("config.toml.before-bca"), &user, &path)?;
        // Kimi reads it at start; another launch may be starting one right now.
        crate::app_session::write_atomic(&path, &text).map_err(|e| format!("Writing {shown} failed: {e}"))?;
    }
    Ok(path.to_string_lossy().to_string())
}

/// Opens a new window for an agent (§4.2 steps 2-5): starts the command, sets the pane options, opens the sidebar
/// on the left and writes the window and pane ids back to the file. On failure the half-made window is closed before
/// the error is returned; the caller decides whether to keep the agent file. Returns (window_id, pane_id).
/// `env` is set in the pane on top of the server's environment (`bca new` passes the PATH it checked).
pub fn open_agent_window(tmux: &Tmux, bca: &str, record: &Agent, launch: &str, env: &[(&str, String)]) -> Res<(String, String)> {
    let name = &record.name;
    let mut args: Vec<String> = ["new-window", "-d", "-P", "-F", "#{window_id} #{pane_id}", "-t", &format!("={SESSION}:"), "-n", name, "-c", &record.cwd]
        .iter().map(|a| a.to_string()).collect();
    for (key, value) in std::iter::once(("BCA_ID", name.clone())).chain(env.iter().map(|(k, v)| (*k, v.clone()))) {
        args.push("-e".into());
        args.push(format!("{key}={value}"));
    }
    args.push(launch.to_string());
    let created = tmux.run(args)?;
    let (window_id, pane_id) = match created.split_once(' ') {
        Some((w, p)) => (w.to_string(), p.to_string()),
        None => return Err(format!("Cannot make sense of tmux new-window's output: {created:?}")),
    };

    let finish = || -> Res<()> {
        // Lock, read again, then write: never overwrite a status a hook has just written or is writing
        {
            let _lock = agent::lock()?;
            let current = agent::load(name)?.unwrap_or_else(|| record.clone());
            agent::save(&Agent { window_id: Some(window_id.clone()), pane_id: Some(pane_id.clone()), ..current })?;
        }
        tmux.run(["set-option", crate::tmux::USER_PANE_SCOPE, "-t", &pane_id, "@bca_status", agent::initial_tab_status(record.kind).name()])?;
        tmux.run(["set-option", "-p", "-t", &pane_id, "remain-on-exit", "on"])?;
        tmux.run(["set-option", "-w", "-t", &window_id, "allow-rename", "off"])?;
        tmux.run(["set-option", "-w", "-t", &window_id, "automatic-rename", "off"])?;
        tmux.run(["split-window", "-h", "-b", "-l", SIDEBAR_WIDTH, "-t", &pane_id, &sidebar_command(bca)])?;
        tmux.run(["select-pane", "-t", &pane_id])?;
        Ok(())
    };
    if let Err(e) = finish() {
        // A half-made window left behind would only add an unusable agent to the sidebar
        if tmux.run(["kill-window", "-t", &window_id]).is_ok() {
            // The window is gone: take its ids back off the record (if they are still ours) and say it exited, so
            // a new launch's `agent::release` can remove it and a failed resume can be resumed again.
            let _lock = agent::lock()?;
            if let Some(current) = agent::load(name)?.filter(|c| c.pane_id.as_deref() == Some(pane_id.as_str())) {
                agent::save(&Agent { pane_id: None, window_id: None, status: Status::Exited, status_since: now_secs(), ..current })?;
            }
        }
        return Err(format!("The agent window was not set up (the command may have exited right after starting): {e}"));
    }
    Ok((window_id, pane_id))
}

/// A filter such as `head` can finish before a read-only report. Other output errors still reach the caller.
pub(crate) fn write_report(write: impl FnOnce(&mut io::StdoutLock<'_>) -> io::Result<()>) -> Res<()> {
    let mut out = io::stdout().lock();
    match write(&mut out).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(format!("Writing the report failed: {error}")),
    }
}

pub fn cmd_ls() -> Res<()> {
    let (agents, problems) = agent::list();
    for p in problems {
        eprintln!("bca: {p}");
    }
    write_report(|out| {
        if agents.is_empty() {
            return writeln!(out, "No agents yet. Start one with bca new claude.");
        }
        let panes = Tmux::from_env().panes();
        let now = now_secs();
        for entry in agent::sorted_entries(agents, &panes) {
            let a = &entry.agent;
            let label = entry.status.label();
            writeln!(
                out, "{:<28} {:<6} {:<14} {:<6} {}",
                a.name, a.kind.as_str(), label, format_age(now.saturating_sub(a.status_since)), a.cwd
            )?;
        }
        Ok(())
    })
}

pub fn cmd_jump() -> Res<()> {
    let tmux = Tmux::from_env();
    let (agents, _) = agent::list();
    let entries = agent::sorted_entries(agents, &tmux.panes());
    match entries.iter().find(|e| e.status.is_waiting()) {
        Some(entry) => actions::jump(&tmux, entry.window.as_deref(), &entry.agent),
        None => {
            let message = "No agent is waiting for you";
            if tmux.run(["display-message", message]).is_err() {
                println!("{message}");
            }
            Ok(())
        }
    }
}

/// The count on the right of the tab bar: how many need approval and how many need a reply. Fast: no git.
pub fn cmd_tally() -> Res<()> {
    let (agents, _) = agent::list();
    let entries = agent::sorted_entries(agents, &Tmux::from_env().panes());
    let count = |status: Status| entries.iter().filter(|e| e.status == status).count();
    print!("{}", tally_text(count(Status::NeedsApproval), count(Status::NeedsReply)));
    Ok(())
}

/// `bca act <action> <name>`: the action entry point the menu and keys share.
pub fn cmd_act(args: &[String]) -> Res<()> {
    let (Some(action), Some(name), None) = (args.first(), args.get(1), args.get(3)) else {
        return Err("usage: bca act jump|right|below|own|even|finder|resume|close <name> [page]".to_string());
    };
    let action = Action::parse(action).ok_or_else(|| format!("Unknown action {action:?}"))?;
    let tmux = Tmux::from_env();
    let bca = bca_exe()?.to_string_lossy().to_string();
    // The menu passes the page it was opened from; only a direct command-line call asks tmux for the current page
    let page = match args.get(2) {
        Some(page) => page.clone(),
        None => actions::current_window(&tmux)?,
    };
    actions::run(&tmux, &bca, action, name, &page)
}

/// The desktop app to start for a bare `bca`: `BCA_APP_EXE` when set, else the installed app (Windows:
/// `%LOCALAPPDATA%\BC Agents\bc-agents.exe` (native) or `bca-app.exe`; macOS: `BC Agents.app` in ~/Applications or
/// /Applications). `None` when there is none.
pub fn desktop_app() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("BCA_APP_EXE").filter(|p| !p.is_empty()) {
        return Some(p.into());
    }
    let home = crate::platform::home_dir();
    let candidates: Vec<std::path::PathBuf> = if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(|| home.join("AppData").join("Local"));
        vec![local.join("BC Agents").join("bc-agents.exe"), local.join("BC Agents").join("bca-app.exe")]
    } else {
        vec![home.join("Applications/BC Agents.app"), std::path::PathBuf::from("/Applications/BC Agents.app")]
    };
    candidates.into_iter().find(|p| p.exists())
}

/// `bca` with no arguments: the desktop app, started detached so closing the terminal does not close it. Without an
/// installed app, the terminal workbench (`bca workbench`).
pub fn cmd_app() -> Res<()> {
    let Some(app) = desktop_app() else {
        eprintln!("No desktop app found; opening the terminal workbench.");
        return cmd_open();
    };
    let mut cmd = if cfg!(target_os = "macos") && app.extension().is_some_and(|e| e == "app") {
        let mut c = std::process::Command::new("open");
        c.arg(&app);
        c
    } else {
        std::process::Command::new(&app)
    };
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map_err(|e| format!("Could not open {}: {e}", app.display()))?;
    Ok(())
}

pub fn cmd_open() -> Res<()> {
    let tmux = Tmux::from_env();
    let cwd = std::env::current_dir().map_err(|e| format!("Cannot get the current directory: {e}"))?;
    {
        let _starting = tmux.start_lock()?;
        tmux.ensure_session(&cwd, &bca_exe()?)?;
    }
    if tmux.inside() {
        println!("Already in BC Agents. prefix j jumps to a waiting agent, prefix n starts a new one.");
        return Ok(());
    }
    Err(tmux.exec_attach())
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parse_new_basic() {
        let p = parse_new(&s(&["claude"])).unwrap().unwrap();
        assert_eq!(p, NewArgs { agent: "claude".into(), dir: None, focus: false, extra: vec![], place: crate::branch::Place::Worktree { task: None } });
    }

    #[test]
    fn parse_new_here_or_own_worktree() {
        use crate::branch::Place;
        assert_eq!(parse_new(&s(&["claude", "--here"])).unwrap().unwrap().place, Place::Here);
        let p = parse_new(&s(&["claude", "--here", "--worktree", "--task", "Fix it"])).unwrap().unwrap();
        assert_eq!(p.place, Place::Worktree { task: Some("Fix it".into()) });
        assert!(parse_new(&s(&["claude", "--task"])).is_err());
    }

    #[test]
    fn parse_new_isolated_takes_a_clone_of_its_own() {
        use crate::branch::Place;
        let p = parse_new(&s(&["claude", "--isolated", "--task", "Fix it"])).unwrap().unwrap();
        assert_eq!(p.place, Place::Isolated { task: Some("Fix it".into()) });
        assert!(parse_new(&s(&["claude", "--isolated", "--here"])).unwrap_err().contains("--here"));
        // After -- it is the agent's own argument.
        assert_eq!(parse_new(&s(&["claude", "--", "--isolated"])).unwrap().unwrap().place, Place::Worktree { task: None });
    }

    #[test]
    fn parse_new_dir_focus_extra() {
        let p = parse_new(&s(&["sh", "/tmp/x/中文 目录", "--focus", "--", "-c", "sleep 600"])).unwrap().unwrap();
        assert_eq!(p.agent, "sh");
        assert_eq!(p.dir.as_deref(), Some("/tmp/x/中文 目录"));
        assert!(p.focus);
        assert_eq!(p.extra, s(&["-c", "sleep 600"]));
    }

    #[test]
    fn parse_new_tmux_binding_form_with_empty_dir() {
        let p = parse_new(&s(&["claude", "", "--focus"])).unwrap().unwrap();
        assert_eq!(p.dir, None);
        assert!(p.focus);
    }

    #[test]
    fn parse_new_errors() {
        assert!(parse_new(&s(&[])).is_err());
        assert!(parse_new(&s(&["claude", "/a", "/b"])).is_err());
    }

    #[test]
    fn help_shows_usage_instead_of_opening_an_agent() {
        for args in [&["--help"][..], &["-h"], &["claude", "--help"], &["claude", "~/proj", "-h"]] {
            assert_eq!(parse_new(&s(args)).unwrap(), None, "{args:?}");
        }
    }

    #[test]
    fn unknown_options_are_rejected_not_used_as_names() {
        for args in [&["--version"][..], &["-v"], &["claude", "--model"], &["claude", "-x", "~/proj"]] {
            assert!(parse_new(&s(args)).is_err(), "{args:?}");
        }
    }

    #[test]
    fn help_after_double_dash_belongs_to_agent() {
        let p = parse_new(&s(&["claude", "--", "--help"])).unwrap().unwrap();
        assert_eq!(p.agent, "claude");
        assert_eq!(p.extra, s(&["--help"]));
    }

    #[test]
    fn focus_after_double_dash_belongs_to_agent() {
        let p = parse_new(&s(&["codex", "--", "--focus"])).unwrap().unwrap();
        assert!(!p.focus);
        assert_eq!(p.extra, s(&["--focus"]));
    }

    #[test]
    fn an_agent_that_is_not_installed_is_named_with_how_to_install_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("bca-missing-agent-{}", std::process::id()));
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let on = |path: &str| PaneEnv { path: path.to_string(), ..PaneEnv::default() };
        let paths = on(&empty.to_string_lossy());
        let home = root.to_string_lossy().to_string();

        let codex = missing_agent("codex", &root, &paths, &home, &[]).expect("codex is not on this PATH");
        assert!(codex.contains("codex") && codex.contains("Codex") && codex.contains("@openai/codex"), "{codex}");
        // No npm here: on a Mac, BC Agents' own Node is installed first and the agent goes into its prefix (no export
        // to add: `bca new` puts that prefix on the pane's PATH); elsewhere the table's command as it is.
        if crate::node_runtime::platform().is_some() {
            assert!(codex.contains(" node install && PATH=") && codex.contains(".bca/runtime/npm-global"), "{codex}");
            assert!(!codex.contains("export PATH"), "{codex}");
        } else {
            assert!(codex.contains("npm install -g @openai/codex"), "{codex}");
        }
        assert!(codex.contains("https://"), "the install page too: {codex}");
        // StepFun without its Pi runtime: the line that installs it into its own folder.
        let step = missing_agent("stepfun", &root, &PaneEnv { stepfun_runtime: String::new(), ..paths.clone() }, &home, &[]);
        if !crate::stepfun::default_runtime_path().is_file() {
            let step = step.expect("no Pi runtime");
            assert!(step.contains("@mariozechner/pi-coding-agent@0.73.1") && step.contains(".local/share/bca/stepfun"), "{step}");
        }
        let unknown = missing_agent("no-such-agent-xyz", &root, &paths, &home, &[]).expect("an unknown program");
        assert!(unknown.contains("no-such-agent-xyz") && unknown.contains("bca agents"), "{unknown}");
        let user = crate::user_agents::UserAgent {
            id: "mybot".into(), label: "My Bot".into(), command: "mybot-cli".into(), args: vec![], install_url: Some("https://example.com/mybot".into()),
        };
        let mine = missing_agent("mybot", &root, &paths, &home, std::slice::from_ref(&user)).expect("an agents.json entry's program");
        assert!(mine.contains("mybot-cli") && mine.contains("My Bot") && mine.contains("https://example.com/mybot"), "{mine}");
        assert_eq!(missing_agent("terminal", &root, &paths, &home, &[]), None);

        for name in ["codex", "mybot-cli", "run.sh", "review-agent"] {
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let found = on(&bin.to_string_lossy());
        assert_eq!(missing_agent("codex", &root, &found, &home, &[]), None);
        assert_eq!(missing_agent("mybot", &root, &found, &home, &[user]), None);
        assert_eq!(missing_agent("bin/run.sh", &root, &on(""), &home, &[]), None, "a path is checked from the folder it starts in");
        assert!(missing_agent("bin/gone.sh", &root, &on(""), &home, &[]).is_some());
        // Relative PATH entries are read from the project folder, as the pane's shell reads them there.
        assert_eq!(missing_agent("review-agent", &root, &on("bin"), &home, &[]), None);
        assert_eq!(missing_agent("review-agent", &bin, &on(":/nowhere"), &home, &[]), None, "an empty entry is the folder itself");
        // Relative overrides are the project's, made absolute for both the check and the pane.
        let env = PaneEnv::for_project(&root, |k| match k { "PATH" => "/bin".into(), "BCA_QWEN_BIN" => "bin/q".into(), "BCA_STEPFUN_RUNTIME" => "rt.js".into(), _ => String::new() });
        assert_eq!(env.qwen_bin, root.join("bin/q").to_string_lossy());
        assert_eq!(env.stepfun_runtime, root.join("rt.js").to_string_lossy());
        let env = PaneEnv::for_project(&root, |k| if k == "BCA_QWEN_BIN" { "qwen-private".into() } else { String::new() });
        assert_eq!(env.qwen_bin, "qwen-private", "a name stays a name");
        // The pane's PATH is this shell's, then BC Agents' own Node and the agents installed with it.
        let env = PaneEnv::for_project(&root, |k| match k { "PATH" => "/u/bin:/bin".into(), "HOME" => "/Users/e".into(), _ => String::new() });
        assert_eq!(env.path, "/u/bin:/bin:/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin");
        // A project-local agent found through an empty PATH entry (the project folder) still starts.
        let env = PaneEnv::for_project(&bin, |k| match k { "PATH" => ":/nowhere".into(), "HOME" => "/Users/e".into(), _ => String::new() });
        assert_eq!(missing_agent("review-agent", &bin, &env, &home, &[]), None, "{}", env.path);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
