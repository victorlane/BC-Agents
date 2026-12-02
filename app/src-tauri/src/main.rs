// A desktop app: no console window on Windows in release builds (`tauri dev` keeps one for its logs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agents;
mod bots;
mod antigravity;
mod clamshell;
mod clis;
mod config;
mod files;
mod fullscreen;
mod goals;
mod models;
mod workbuddy;
mod layout;
mod limits;
mod quota;
mod qwen;
mod jev;
mod language;
mod notify;
mod daily;
mod pm;
mod power;
mod preview;
mod projectscan;
mod lid;
mod pty;
mod resources;
mod remote;
mod remotecontrol;
mod search;
mod seen;
mod session;
mod setup;
mod stale;
mod statusline;
mod tasks;
mod taskgoals;
mod update;

use agents::{AgentView, Branches, PendingQuestions};
use config::Config;
use portable_pty::PtySize;
use pty::Ptys;
use tasks::{Changed, Pick, TaskFile, Tasks};
use bca::menu::load_recent;
use bca::tmux::find_tmux_bin;
use std::path::Path;
use std::process::Stdio;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager, State};

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

#[tauri::command]
async fn pty_write(ptys: State<'_, Ptys>, id: u32, data: String) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ptys.write(id, &data)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pty_resize(ptys: State<'_, Ptys>, id: u32, cols: u16, rows: u16) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ptys.resize(id, size(cols, rows))).await.map_err(|e| e.to_string())?
}

/// Runs `work` on the blocking pool, so neither the main thread (sync commands run there) nor an async worker waits
/// on tmux, a subprocess or the disk.
async fn off_main<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())
}

/// A task-list (or bot) operation on the blocking pool: a launch can hold their locks for seconds, and the main
/// thread must never be the one waiting.
async fn with_state<T: Send + 'static>(app: AppHandle, work: impl FnOnce(&Config, &Tasks, &bots::Bots) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    off_main(move || work(&app.state::<Config>(), &app.state::<Tasks>(), &app.state::<bots::Bots>())).await?
}

/// The page's terminal has written this PTY's output up to `seq` (flow control, see `pty::Flow`).
#[tauri::command]
async fn pty_ack(ptys: State<'_, Ptys>, id: u32, seq: u64) -> Result<(), String> {
    ptys.ack(id, seq);
    Ok(())
}

/// A newly loaded page (`owner`: its instance id; `navigated_at`: its `performance.timeOrigin`) retires the
/// terminals an earlier document attached. A claim from an older document than the current owner is refused.
#[tauri::command]
async fn pty_claim(ptys: State<'_, Ptys>, owner: String, navigated_at: f64) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    off_main(move || ptys.claim(&owner, navigated_at)).await?
}

#[tauri::command]
async fn pty_kill(ptys: State<'_, Ptys>, id: u32) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ptys.kill(id)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn agents_list(branches: State<Branches>, pending: State<PendingQuestions>) -> Vec<AgentView> {
    agents::snapshot(&branches, &pending)
}

/// Progress page (GOALS.md files and where each agent works). Reads transcripts, so it runs off the main thread.
#[tauri::command]
async fn goals_get() -> Result<goals::Goals, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let (agents, _) = bca::agent::list();
        let places: Vec<goals::AgentWhere> = agents
            .iter()
            .map(|a| goals::AgentWhere { name: &a.name, kind: a.kind.as_str(), cwd: &a.cwd, session_id: a.session_id.as_deref() })
            .collect();
        goals::collect(&places)
    }).await.map_err(|e| e.to_string())
}

/// The live agents whose conversations mention `query`. Reads transcripts, so it runs off the main thread.
#[tauri::command]
async fn search_conversations(app: AppHandle, query: String) -> Result<Vec<search::Hit>, String> {
    off_main(move || {
        let agents = bca::agent::list().0;
        app.state::<search::SearchCache>().search(&search_sessions(&agents), &query)
    }).await
}

/// Fetch only the requested Codex session's file labels, using the existing incremental transcript cache.
#[tauri::command]
async fn codex_file_link_labels(app: AppHandle, name: String, session_id: String) -> Result<Vec<search::CodexFileLink>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        bca::agent::check_name(&name)?;
        let record = bca::agent::load(&name)?.ok_or("conversation not found")?;
        if record.kind != bca::agent::Kind::Codex || record.session_id.as_deref() != Some(session_id.as_str()) {
            return Err("conversation changed".to_string());
        }
        let session = search::Session { agent: &name, kind: "codex", session_id: &session_id };
        let labels = app.state::<search::SearchCache>().codex_file_link_labels(&session);
        Ok(labels)
    }).await.map_err(|e| e.to_string())?
}

fn search_sessions(agents: &[bca::agent::Agent]) -> Vec<search::Session<'_>> {
    agents
        .iter()
        .filter_map(|a| Some(search::Session { agent: &a.name, kind: a.kind.as_str(), session_id: a.session_id.as_deref()? }))
        .collect()
}

/// Memory per live agent and for the machine. Spawns `ps` and tmux, so off the main thread.
#[tauri::command]
async fn resources_get() -> Result<resources::Resources, String> {
    off_main(resources::collect).await
}

#[tauri::command]
async fn power_get(app: AppHandle) -> Result<power::Status, String> {
    off_main(move || app.state::<power::Power>().get()).await?
}

#[tauri::command]
async fn power_set(app: AppHandle, mode: power::Mode) -> Result<power::Status, String> {
    off_main(move || app.state::<power::Power>().set(mode)).await?
}

#[tauri::command]
async fn power_timer(app: AppHandle, minutes: Option<u32>) -> Result<power::Status, String> {
    off_main(move || app.state::<power::Power>().timer(minutes)).await?
}

#[tauri::command]
async fn power_lid(app: AppHandle, enabled: bool) -> Result<power::Status, String> {
    off_main(move || app.state::<power::Power>().set_lid(enabled)).await?
}

#[tauri::command]
async fn power_lid_setup(app: AppHandle) -> Result<power::Status, String> {
    off_main(move || app.state::<power::Power>().authorize_lid()).await?
}

/// How new and resumed agents start: "bypass" (no-approval flags) or "own" (each agent's own settings). A fresh
/// install that has not chosen yet reads as "own", which is what its agents would get.
#[tauri::command]
fn permissions_get() -> bca::launch::Permissions {
    bca::launch::permissions()
}

/// Whether the choice was made (or carried over from an earlier version). `false` only on a fresh install that
/// has not answered: the window asks before the first agent starts.
#[tauri::command]
fn permissions_chosen() -> bool {
    bca::launch::settle_permissions().is_some()
}

#[tauri::command]
fn permissions_set(mode: bca::launch::Permissions) -> Result<(), String> {
    bca::launch::save_permissions(mode)
}

/// Whether the first-run guide was finished or skipped (settings.json `guide_done`).
#[tauri::command]
fn guide_done_get() -> bool {
    bca::launch::guide_done()
}

#[tauri::command]
fn guide_done_set() -> Result<(), String> {
    bca::launch::save_guide_done()
}

/// Models each agent CLI offers here (Claude, Codex, CodeBuddy). Starts two CLIs briefly, so off the main thread.
#[tauri::command]
async fn models_list(cfg: State<'_, Config>) -> Result<Vec<models::AgentModels>, String> {
    let probe = cfg.home.join("model-probe");
    off_main(move || models::collect(&probe)).await
}

#[tauri::command]
async fn agent_new(app: AppHandle, kind: String, cwd: String) -> Result<String, String> {
    off_main(move || session::create_offered_agent(&app.state::<Config>(), &kind, &cwd, None, None)).await?
}

/// Ends the agent and takes it off its task.
#[tauri::command]
async fn agent_kill(app: AppHandle, name: String) -> Result<TaskFile, String> {
    off_main(move || app.state::<Tasks>().kill_agent(&app.state::<Config>(), &name)).await?
}

/// `null` before the first start of this version.
#[tauri::command]
fn seen_load(cfg: State<Config>) -> Result<Option<seen::Seen>, String> {
    seen::load(&cfg)
}

#[tauri::command]
fn seen_save(cfg: State<Config>, seen: seen::Seen) -> Result<(), String> {
    seen::save(&cfg, &seen)
}

/// Window title and Dock badge: how many agents need the user.
#[tauri::command]
fn set_attention(app: AppHandle, count: usize) {
    agents::show_waiting(&app, count);
}

/// A macOS notification for an agent that needs the user; a click on it comes back as the `notify-jump` event.
#[tauri::command]
fn notify_send(app: AppHandle, agent: String, title: String, body: String) -> Result<(), String> {
    notify::send(app, agent, title, body)
}

/// Takes these agents' notifications out of Notification Center; the others stay.
#[tauri::command]
fn notify_remove(agents: Vec<String>) {
    notify::remove(&agents)
}

/// The end of Jev's `waiting-log.jsonl` (APP-SPEC-C1); `None` when there is no such file.
#[tauri::command]
fn jev_log_tail() -> Option<String> {
    jev::log_tail()
}

/// Plan limits for the sidebar footer; later changes arrive as the `limits` event. Shares the watcher's Codex cache.
#[tauri::command]
async fn limits_get(app: AppHandle) -> Result<limits::Limits, String> {
    off_main(move || {
        let slow = app.state::<limits::SlowLimits>();
        limits::collect(&app.state::<Config>(), &mut slow.codex_cache(), &slow)
    }).await
}

#[tauri::command]
fn limits_refresh(slow: State<limits::SlowLimits>) {
    slow.refresh.request();
}

#[tauri::command]
async fn tasks_load(app: AppHandle) -> Result<TaskFile, String> {
    with_state(app, |cfg, tasks, _| tasks.load(cfg)).await
}

/// What to tell the user when the CLI the hooks call is not this app's match, given what `<bin> version` said.
/// A CLI from before the command existed fails it, which is a mismatch too.
fn cli_notice(bin: &str, reported: std::io::Result<std::process::Output>) -> Option<String> {
    const FIX: &str = "请用和 App 同一个安装包里的 bin/bca 替换它，或从安装包重新把 BC Agents.app 拖进「应用程序」（App 里自带配套的命令行），然后重开 BC Agents。";
    const FIX_EN: &str = "Replace it with bin/bca from the same package as the app, or drag BC Agents.app from the package into Applications again (the app carries its own command line), then reopen BC Agents.";
    match reported {
        Ok(out) if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == bca::SOURCE => None,
        Ok(_) => Some(trf!("命令行 {bin} 和这个 App 不是同一版：对话状态、提醒和项目经理可能出错。{FIX}",
            "The command line {bin} is not the same version as this app: conversation status, alerts and the Project Manager may go wrong. {FIX_EN}")),
        Err(e) => Some(trf!("命令行 {bin} 运行不了（{e}）：对话状态不会更新，不会有提醒，项目经理也开不了。{FIX}",
            "The command line {bin} does not run ({e}): conversation status will not update, there will be no alerts, and the Project Manager cannot open. {FIX_EN}")),
    }
}

/// Hooks and the 项目经理 run `cfg.bca_bin`: the CLI inside the app, or one installed apart from it. A missing
/// one, or one from another build, goes unnoticed until a status looks wrong. `None` when it runs and matches.
#[tauri::command]
async fn cli_mismatch(cfg: State<'_, Config>) -> Result<Option<String>, String> {
    let bin = cfg.bca_bin.clone();
    off_main(move || {
        if !bca::clis::bca_usable(&bin) {
            return Some(tr(pm::NO_CLI, pm::NO_CLI_EN).into());
        }
        cli_notice(&bin, cli_version(&bin))
    }).await
}

/// `<bin> version`, given at most 10 s: a CLI that hangs reads as one that does not run.
fn cli_version(bin: &str) -> std::io::Result<std::process::Output> {
    let limits = bca::subprocess::Limits { timeout: std::time::Duration::from_secs(10), max_bytes: 4096, own_group: true };
    let out = bca::subprocess::run(bca::platform::command(bin).arg("version").stdin(Stdio::null()), &limits)?;
    let status = out.status.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer within 10 s"))?;
    Ok(std::process::Output { status, stdout: out.stdout, stderr: out.stderr })
}

/// Run once by the window at launch: cleans up after an update that changed the signing certificate (F28) and
/// says whether the chats' terminal server still runs under the old signature.
#[tauri::command]
async fn stale_terminal_check(cfg: State<'_, Config>) -> Result<Option<stale::Notice>, String> {
    let (home, socket) = (cfg.home.clone(), cfg.socket.clone());
    tauri::async_runtime::spawn_blocking(move || stale::sweep(&home, &socket)).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn stale_terminal_restart(cfg: State<'_, Config>) -> Result<(), String> {
    let (home, socket) = (cfg.home.clone(), cfg.socket.clone());
    tauri::async_runtime::spawn_blocking(move || stale::restart_terminal_server(&home, &socket)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn stale_terminal_dismiss(cfg: State<Config>) {
    stale::forget_old_terminal_server(&cfg.home);
}

/// Personal resident bots can be joined without starting a CLI session.
#[tauri::command]
async fn bot_list(app: AppHandle) -> Result<Vec<bots::ResidentBot>, String> {
    with_state(app, |cfg, _, bots| bots.list(cfg)).await
}

#[tauri::command]
async fn bot_join(app: AppHandle, id: String) -> Result<Vec<bots::ResidentBot>, String> {
    with_state(app, move |cfg, _, bots| bots.join(cfg, &id)).await
}

#[tauri::command]
async fn bot_leave(app: AppHandle, id: String) -> Result<Vec<bots::ResidentBot>, String> {
    with_state(app, move |cfg, _, bots| bots.leave(cfg, &id)).await
}

#[tauri::command]
async fn bot_save(app: AppHandle, id: String, profile: bots::Profile) -> Result<Vec<bots::ResidentBot>, String> {
    with_state(app, move |cfg, _, bots| bots.save(cfg, &id, profile)).await
}

#[tauri::command]
async fn bot_open(app: AppHandle, id: String, kind: String, model: Option<String>, effort: Option<String>) -> Result<Changed, String> {
    off_main(move || {
        let (cfg, tasks) = (app.state::<Config>(), app.state::<Tasks>());
        app.state::<bots::Bots>().open(&cfg, &id, |bot| {
            tasks.open_pinned(&cfg, &bot.dir, &bot.name, &kind,
                Pick { model: model.as_deref(), effort: effort.as_deref() })
        })
    }).await?
}

/// The project manager's folder (its task is the one whose project is this folder).
#[tauri::command]
fn pm_dir(cfg: State<Config>) -> Result<String, String> {
    pm::ensure_dir(&cfg)
}

/// The project manager's task with an agent in it (`kind`, as picked the first time): started the first time and
/// again after it was ended. It works in its own folder, which holds its instructions.
#[tauri::command]
async fn pm_open(app: AppHandle, kind: String, model: Option<String>, effort: Option<String>) -> Result<Changed, String> {
    off_main(move || {
        let (cfg, tasks) = (app.state::<Config>(), app.state::<Tasks>());
        pm::require_cli(&cfg)?;
        let dir = pm::ensure_dir(&cfg)?;
        tasks.open_pinned(&cfg, &dir, pm::TASK_NAME, &kind, Pick { model: model.as_deref(), effort: effort.as_deref() })
    }).await?
}

/// The 每日分析 folder (its task is pinned under 项目经理).
#[tauri::command]
fn daily_dir(cfg: State<Config>) -> Result<String, String> {
    daily::ensure_dir(&cfg)
}

/// The 每日分析 task with an agent in it, started like the project manager's. Scheduling is user-configured.
#[tauri::command]
async fn daily_open(app: AppHandle, kind: String, model: Option<String>, effort: Option<String>) -> Result<Changed, String> {
    off_main(move || {
        let (cfg, tasks) = (app.state::<Config>(), app.state::<Tasks>());
        let dir = daily::ensure_dir(&cfg)?;
        tasks.open_pinned(&cfg, &dir, daily::TASK_NAME, &kind, Pick { model: model.as_deref(), effort: effort.as_deref() })
    }).await?
}

/// `name` may be empty (the task is then called "任务 N").
#[tauri::command]
async fn task_new(app: AppHandle, project: String, name: String, kind: String, model: Option<String>, effort: Option<String>) -> Result<Changed, String> {
    off_main(move || app.state::<Tasks>().create(&app.state::<Config>(), &project, &name, &kind,
        Pick { model: model.as_deref(), effort: effort.as_deref() })).await?
}

#[tauri::command]
async fn task_add_agent(app: AppHandle, id: String, kind: String, model: Option<String>, effort: Option<String>) -> Result<Changed, String> {
    off_main(move || app.state::<Tasks>().add_agent(&app.state::<Config>(), &id, &kind,
        Pick { model: model.as_deref(), effort: effort.as_deref() })).await?
}

/// The user's own name for an agent (its tab); blank goes back to the conversation topic.
#[tauri::command]
async fn agent_rename(name: String, label: String) -> Result<(), String> {
    off_main(move || {
        bca::agent::check_name(&name)?;
        let _lock = bca::agent::lock()?;
        let mut record = bca::agent::load(&name)?.ok_or_else(|| format!("no agent named {name}"))?;
        let label = label.trim();
        record.label = (!label.is_empty()).then(|| label.to_string());
        bca::agent::save(&record)
    }).await?
}

#[tauri::command]
async fn task_rename(app: AppHandle, id: String, name: String) -> Result<TaskFile, String> {
    with_state(app, move |cfg, tasks, _| tasks.rename(cfg, &id, &name)).await
}

#[tauri::command]
async fn task_set_current(app: AppHandle, id: String) -> Result<TaskFile, String> {
    with_state(app, move |cfg, tasks, _| tasks.set_current(cfg, &id)).await
}

#[tauri::command]
async fn task_move_agent(app: AppHandle, name: String, to_id: String) -> Result<TaskFile, String> {
    with_state(app, move |cfg, tasks, _| tasks.move_agent(cfg, &name, &to_id)).await
}

/// A conversation dropped on a folder without tasks: a new task there takes it over.
#[tauri::command]
async fn task_new_with_agent(app: AppHandle, project: String, name: String) -> Result<TaskFile, String> {
    with_state(app, move |cfg, tasks, _| tasks.create_with_agent(cfg, &project, &name)).await
}

#[tauri::command]
async fn task_delete(app: AppHandle, id: String) -> Result<TaskFile, String> {
    off_main(move || app.state::<Tasks>().delete(&app.state::<Config>(), &id)).await?
}

#[tauri::command]
async fn project_reorder(app: AppHandle, paths: Vec<String>) -> Result<TaskFile, String> {
    with_state(app, move |cfg, tasks, _| tasks.reorder_projects(cfg, &paths)).await
}

#[tauri::command]
async fn task_reorder(app: AppHandle, project: String, ids: Vec<String>) -> Result<TaskFile, String> {
    with_state(app, move |cfg, tasks, _| tasks.reorder_tasks(cfg, &project, &ids)).await
}

fn task_file(cfg: &Config) -> Result<TaskFile, String> {
    Ok(tasks::read(cfg)?.unwrap_or_default())
}

/// Each task's 终点／重点／清单 file, by task id.
#[tauri::command]
async fn task_goals_get(cfg: State<'_, Config>) -> Result<std::collections::BTreeMap<String, taskgoals::TaskGoal>, String> {
    let cfg = cfg.inner().clone();
    tauri::async_runtime::spawn_blocking(move || Ok(taskgoals::read_all(&cfg.home, &task_file(&cfg)?)))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn task_goal_save(cfg: State<'_, Config>, id: String, expected: String, text: String) -> Result<taskgoals::Saved, String> {
    let cfg = cfg.inner().clone();
    tauri::async_runtime::spawn_blocking(move || taskgoals::save(&cfg, &task_file(&cfg)?, &id, &expected, &text))
        .await.map_err(|e| e.to_string())?
}

/// Queues a message to the task's conversations: `draft` asks one of them to write the file, otherwise all are
/// told where it is. Returns each submission outcome.
#[tauri::command]
async fn task_goal_tell(cfg: State<'_, Config>, ptys: State<'_, pty::Ptys>, id: String, draft: bool) -> Result<taskgoals::Told, String> {
    let cfg = cfg.inner().clone();
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (mut records, _) = bca::agent::list();
        let tmux = bca::tmux::Tmux::from_env();
        let panes = tmux.panes();
        for record in &mut records { record.status = record.effective_status(&panes); }
        // A conversation nobody has typed in yet gets the text pasted straight in; that must not mix with a keystroke.
        taskgoals::tell(&cfg, &task_file(&cfg)?, &id, draft, &records, &tmux, &ptys)
    }).await.map_err(|e| e.to_string())?
}

/// Gives the task's `index`th checklist line (shown as `text`) to the conversation `agent`.
#[tauri::command]
async fn task_goal_assign(cfg: State<'_, Config>, ptys: State<'_, pty::Ptys>, id: String, index: usize, text: String, agent: String) -> Result<taskgoals::Assigned, String> {
    let cfg = cfg.inner().clone();
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (mut records, _) = bca::agent::list();
        let tmux = bca::tmux::Tmux::from_env();
        let panes = tmux.panes();
        for record in &mut records { record.status = record.effective_status(&panes); }
        taskgoals::assign(&cfg, &task_file(&cfg)?, &id, index, &text, &agent, &records, &tmux, &ptys)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn agent_reorder(app: AppHandle, task: String, names: Vec<String>) -> Result<TaskFile, String> {
    names.iter().try_for_each(|name| bca::agent::check_name(name))?;
    with_state(app, move |cfg, tasks, _| tasks.reorder_agents(cfg, &task, &names)).await
}

#[tauri::command]
async fn path_reveal(path: String) -> Result<(), String> {
    off_main(move || session::reveal(&path)).await?
}

/// Which of the paths written in a terminal exist; relative ones are taken from the agent's directory.
#[tauri::command]
fn paths_resolve(paths: Vec<String>, cwd: String) -> Vec<Option<files::Resolved>> {
    let home = std::env::var("HOME").unwrap_or_default();
    paths.iter().take(64).map(|p| files::resolve(p, &cwd, &home)).collect()
}

#[tauri::command]
async fn path_open(target: String) -> Result<(), String> {
    off_main(move || files::open(&target)).await?
}

/// Raw bytes, so a screenshot is not inflated into a JSON number array. Up to 30 MB: off the main thread.
#[tauri::command]
async fn file_read(path: String) -> Result<tauri::ipc::Response, String> {
    off_main(move || files::read(&path).map(tauri::ipc::Response::new)).await?
}

#[tauri::command]
async fn docx_preview(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || files::docx_preview(&path)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn file_save(path: String, expected: String, text: String) -> Result<(), String> {
    files::save_markdown(&path, &expected, &text)
}

/// Body: the dropped file's bytes; header `x-name`: its file name (percent-encoded, headers are ASCII).
#[tauri::command]
fn drop_save(cfg: State<Config>, request: tauri::ipc::Request) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err(tr("没有收到文件内容", "No file content received").into()) };
    let name = request.headers().get("x-name").and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = percent_decode(name);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    files::save_drop(&cfg.home.join("drops"), &name, bytes, stamp)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%' && i + 2 < b.len())
            .then(|| std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()))
            .flatten();
        if let Some(v) = hex {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tauri::command]
fn app_name() -> &'static str {
    config::app_name()
}

#[tauri::command]
async fn agent_resume(app: AppHandle, name: String) -> Result<(), String> {
    bca::agent::check_name(&name)?;
    off_main(move || session::resume_agent(&app.state::<Config>(), &name)).await?
}

#[tauri::command]
async fn agent_retry(app: AppHandle, name: String) -> Result<(), String> {
    bca::agent::check_name(&name)?;
    off_main(move || session::retry_agent(&app.state::<Config>(), &name)).await?
}

/// Why `name` ended right after it started; `None` when it did not (or its dead pane is gone).
#[tauri::command]
async fn agent_launch_failure(name: String) -> Result<Option<bca::launch_failure::LaunchFailure>, String> {
    bca::agent::check_name(&name)?;
    tauri::async_runtime::spawn_blocking(move || {
        let Some(record) = bca::agent::load(&name)? else { return Ok(None) };
        Ok(bca::launch_failure::check(&bca::tmux::Tmux::from_env(), &record))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn agent_reveal(name: String) -> Result<(), String> {
    bca::agent::check_name(&name)?;
    off_main(move || {
        let record = bca::agent::load(&name)?.ok_or_else(|| format!("no agent named {name}"))?;
        session::reveal(&record.cwd)
    }).await?
}

/// Recently used directories that still exist.
#[tauri::command]
fn recent_dirs() -> Result<Vec<String>, String> {
    Ok(load_recent()?.into_iter().filter(|d| Path::new(d).is_dir()).collect())
}

/// Opens a PTY running `tmux attach` for the agent's session.
#[tauri::command]
async fn term_attach(
    app: AppHandle,
    ptys: State<'_, Ptys>,
    cfg: State<'_, Config>,
    name: String,
    cols: u16,
    rows: u16,
    owner: String,
) -> Result<u32, String> {
    bca::agent::check_name(&name)?;
    let ptys = ptys.inner().clone();
    let socket = cfg.socket.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let tmux = bca::tmux::Tmux::from_env();
        if let Err(e) = session::ensure_links(&tmux) {
            eprintln!("bca: tmux links: {e}");
        }
        let record = bca::agent::load(&name)?.ok_or("conversation not found")?;
        let (target, pane) = session::attachment_target(&tmux, &record)?;
        let program = find_tmux_bin().to_string_lossy().into_owned();
        let args = vec!["-L".into(), socket, "attach".into(), "-t".into(), target];
        ptys.spawn(app, &program, &args, size(cols, rows), None, &[], &pane, &owner)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn term_shift_enter(ptys: State<'_, Ptys>, name: String, id: Option<u32>) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(id) = id {
            return ptys.session_input(id, |pane| bca::tmux::Tmux::from_env()
                .run(["send-keys", "-t", pane, "-l", "\x1b[13;2u"]).map(|_| ()));
        }
        bca::agent::check_name(&name)?;
        let record = bca::agent::load(&name)?.ok_or("conversation not found")?;
        let pane = record.pane_id.ok_or("conversation has no pane")?;
        ptys.serialize_input(&pane, || session::send_shift_enter(&name)).and_then(|sent| sent)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn term_leave_scroll(ptys: State<'_, Ptys>, name: String, id: Option<u32>) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(id) = id {
            return ptys.session_input(id, |pane| {
                let cancel = format!("send-keys -t '{pane}' -X cancel");
                bca::tmux::Tmux::from_env().run(["if-shell", "-F", "-t", pane, "#{pane_in_mode}", &cancel]).map(|_| ())
            });
        }
        bca::agent::check_name(&name)?;
        session::leave_scroll(&name)
    }).await.map_err(|e| e.to_string())?
}

/// Text a mouse selection in tmux handed over (OSC 52). `pbcopy` reads UTF-8 because `config::init` set LANG.
#[tauri::command]
async fn clipboard_write(text: String) -> Result<(), String> {
    off_main(move || bca::platform::set_clipboard(&text)).await?
}

#[tauri::command]
fn layout_save(cfg: State<Config>, task_id: String, json: String) -> Result<(), String> {
    layout::save(&cfg, &task_id, &json)
}

#[tauri::command]
fn layout_load(cfg: State<Config>, task_id: String) -> Result<Option<String>, String> {
    layout::load(&cfg, &task_id)
}

/// The first language in System Settings → Language & Region, e.g. "en-US" or "zh-Hans-CN".
#[cfg(target_os = "macos")]
fn preferred_language() -> Option<String> {
    objc2_foundation::NSLocale::preferredLanguages().firstObject().map(|l| l.to_string())
}

#[cfg(not(target_os = "macos"))]
fn preferred_language() -> Option<String> {
    bca::platform::user_locale()
}

/// Chinese for a Chinese system, English for anything else, as macOS's own menu items (About, Hide, Quit) do: what
/// "Follow the Mac" means for the window and the menu bar (`language::chinese_for`).
fn menu_in_chinese(preferred: Option<&str>) -> bool {
    preferred.is_some_and(|l| l.starts_with("zh"))
}

/// The language of the window (i18n.ts), the menu bar and the messages this side sends (`tr`, `trf!`): the choice
/// in the app's home (BC Agents → Language), else the Mac's language; precedence in `bca::lang`. Read once per launch,
/// so a new choice applies after a restart. Chinese in unit tests, whose expectations are written in Chinese.
#[tauri::command]
fn ui_chinese() -> bool {
    if cfg!(test) { return true; }
    static CHINESE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CHINESE.get_or_init(|| {
        language::chinese_for(bca::lang::choice_in(&bca::agent::bca_home()), preferred_language().as_deref())
    })
}

/// A message the page shows, in the chosen language.
pub(crate) fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if ui_chinese() { zh } else { en }
}

/// `format!` with a Chinese and an English template, picked like `tr`.
#[macro_export]
macro_rules! trf {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::ui_chinese() { format!($zh $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

/// Cmd+N / Cmd+T / Cmd+W / Cmd+J / Cmd+O (and Cmd+K, Cmd+B, Cmd+D, Shift+Cmd+D) live in the native menu: macOS handles menu shortcuts before the page sees the key,
/// and the stock menu would make Cmd+W close the whole window.
fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let chinese = ui_chinese();
    let tr = |zh: &'static str, en: &'static str| if chinese { zh } else { en };
    let item = |id: &str, text: &str, accel: &str| MenuItemBuilder::with_id(id, text).accelerator(menu_accel(accel)).build(app);
    let app_menu = SubmenuBuilder::new(app, "BC Agents")
        .about(None)
        .item(&MenuItemBuilder::with_id("check-update", tr("检查更新…", "Check for Updates…")).build(app)?)
        .separator()
        .item(&item("appearance", tr("外观…", "Appearance…"), "CmdOrCtrl+,")?)
        .item(&language::submenu(app, chinese)?)
        .item(&MenuItemBuilder::with_id("setup-check", tr("准备情况…", "Setup Checklist…")).build(app)?)
        .separator();
    // Hide, Hide Others and Show All are macOS's application menu; Windows has none of them.
    #[cfg(target_os = "macos")]
    let app_menu = app_menu.hide().hide_others().show_all().separator();
    let app_menu = app_menu.quit().build()?;
    let file_menu = SubmenuBuilder::new(app, tr("文件", "File"))
        .item(&item("new-task", tr("新建任务", "New Task"), "CmdOrCtrl+N")?)
        .item(&item("new", tr("在当前任务里加 agent", "Add Agent to Current Task"), "CmdOrCtrl+T")?)
        .item(&item("close", tr("关闭面板", "Close Panel"), "CmdOrCtrl+W")?)
        .item(&item("reopen-closed", tr("重新打开关闭的标签", "Reopen Closed Tab"), "CmdOrCtrl+Shift+T")?)
        .item(&item("open-file", tr("打开文件…", "Open File…"), "CmdOrCtrl+O")?)
        .separator()
        .item(&item("jump", tr("跳到最急的在等你的 agent", "Jump to Most Urgent Waiting Agent"), "CmdOrCtrl+J")?)
        .build()?;
    let edit_menu = SubmenuBuilder::new(app, tr("编辑", "Edit"))
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let view_menu = SubmenuBuilder::new(app, tr("显示", "View"))
        .item(&item("search", tr("搜索对话", "Search Conversations"), "CmdOrCtrl+K")?)
        .item(&item("sidebar", tr("显示或隐藏侧栏", "Show or Hide Sidebar"), "CmdOrCtrl+B")?)
        .separator()
        .item(&item("font-bigger", tr("终端字号放大", "Bigger Terminal Text"), "CmdOrCtrl+=")?)
        .item(&item("font-smaller", tr("终端字号缩小", "Smaller Terminal Text"), "CmdOrCtrl+-")?)
        .item(&item("font-default", tr("终端默认字号", "Default Terminal Text Size"), "CmdOrCtrl+0")?)
        .item(&item("sidebar-font-bigger", tr("侧栏字号放大", "Bigger Sidebar Text"), "Alt+CmdOrCtrl+=")?)
        .item(&item("sidebar-font-smaller", tr("侧栏字号缩小", "Smaller Sidebar Text"), "Alt+CmdOrCtrl+-")?)
        .item(&item("sidebar-font-default", tr("侧栏默认字号", "Default Sidebar Text Size"), "Alt+CmdOrCtrl+0")?)
        .separator()
        .item(&item("split-down", tr("上下分屏", "Split Down"), "CmdOrCtrl+Shift+D")?)
        .item(&item("split-right", tr("左右分屏", "Split Right"), "CmdOrCtrl+D")?)
        .build()?;
    let window_menu = SubmenuBuilder::new(app, tr("窗口", "Window")).minimize().maximize().build()?;
    // On Windows the stock Edit items take Ctrl+C/V/X/A/Z from the terminals (Ctrl+C would never interrupt an
    // agent); the page copies and pastes itself there (terminal.ts), so the menu is left out.
    if cfg!(windows) {
        return MenuBuilder::new(app).items(&[&app_menu, &file_menu, &view_menu, &window_menu]).build();
    }
    MenuBuilder::new(app).items(&[&app_menu, &file_menu, &edit_menu, &view_menu, &window_menu]).build()
}

/// A menu shortcut for this platform. macOS keeps Cmd. On Windows Ctrl+key belongs to the terminal (Ctrl+D ends
/// input, Ctrl+W deletes a word, Ctrl+K kills a line, Ctrl+J is a new line), so the app takes Ctrl+Shift+key, as
/// Windows Terminal does; a shortcut that already has Shift adds Alt.
fn menu_accel(accel: &str) -> String {
    if !cfg!(windows) {
        return accel.to_string();
    }
    let shifted = accel.contains("Shift+");
    let alt = accel.contains("Alt+");
    let key = accel.rsplit('+').next().unwrap_or(accel);
    // `CmdOrCtrl+-` and `CmdOrCtrl+=` end in the key itself after a `+`.
    let key = if accel.ends_with("++") { "+" } else { key };
    let mut out = String::from("Ctrl+");
    if shifted || alt {
        out.push_str("Alt+");
    }
    out.push_str("Shift+");
    out.push_str(key);
    out
}

fn main() {
    bca::platform::ensure_home();
    bca::platform::scrub_launcher_env();
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() == 2 && args[1] == "--source-version" {
        println!("{}", bca::SOURCE);
        return;
    }
    if args.get(1).is_some_and(|a| a == "--power-watchdog") {
        if let Some(file) = args.get(2) {
            if let Err(e) = lid::watchdog(Path::new(file)) { eprintln!("BC Agents 合盖恢复：{e}"); std::process::exit(1); }
        } else { std::process::exit(2); }
        return;
    }
    update::remember_launch_env();
    let cfg = config::init();
    // Before anything writes into the home: an existing user's home keeps starting agents as before (`bypass`),
    // a fresh one is marked so the window asks before its first agent (`bca::launch::settle_permissions_in`).
    bca::launch::settle_permissions();
    std::fs::create_dir_all(&cfg.home).unwrap_or_else(|e| panic!("cannot create {}: {e}", cfg.home.display()));
    // Windows: conversations started before pane ids were session-qualified open again (`qualify_legacy_ids`).
    if cfg!(windows) {
        let fixed = bca::app_session::qualify_legacy_ids(&bca::tmux::Tmux::from_env());
        if fixed > 0 {
            eprintln!("bca-app: qualified the psmux ids of {fixed} conversation(s)");
        }
    }
    // Recorded for the CLI and the agents' hooks, which follow the Mac when no language is chosen (`bca::lang`).
    if let Some(tag) = preferred_language()
        && let Err(e) = bca::lang::save_system_language(&cfg.home, &tag)
    {
        eprintln!("bca-app: system language not recorded: {e}");
    }
    // Read before the window can start an agent: one new session and the tmux server no longer looks gone.
    let power = power::Power::new(&cfg.home);
    let mut context = tauri::generate_context!();
    update::configure(&mut context);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::Pending::default())
        .manage(cfg)
        .manage(Ptys::default())
        .manage(Branches::default())
        .manage(PendingQuestions::default())
        .manage(Tasks::default())
        .manage(bots::Bots::default())
        .manage(limits::SlowLimits::default())
        .manage(search::SearchCache::default())
        .manage(power)
        .manage(remotecontrol::RemoteMacs::default())
        .manage(preview::Grants::default())
        .register_asynchronous_uri_scheme_protocol(preview::SCHEME, |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(preview::respond(&app.state::<preview::Grants>(), &request));
            });
        })
        .menu(build_menu)
        .on_menu_event(|app, event| {
            if let Err(e) = app.emit("menu", event.id().as_ref()) {
                eprintln!("bca-app: emit menu failed: {e}");
            }
        })
        .setup(|app| {
            clis::spawn_shell_read(app.handle().clone(), app.state::<Config>().home.clone());
            power::spawn_watcher(app.handle().clone());
            agents::spawn_watcher(app.handle().clone());
            limits::spawn_watcher(app.handle().clone());
            fullscreen::spawn_watcher(app.handle().clone());
            // After a restart of the Mac nothing is reopened here: a conversation comes back when it is opened
            // (Eddie 11-22), so starting up does not relaunch every agent at once.
            // Read the open conversations once now, so the first search does not wait (about a second for 150 MB).
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let agents = bca::agent::list().0;
                handle.state::<search::SearchCache>().warm(&search_sessions(&agents));
                // Async question tools can be answered without changing the agent's running status.
                // Keep this transcript work off the UI and the inbox pump's polling thread.
                loop {
                    let agents = bca::agent::list().0;
                    let sessions: Vec<_> = agents.iter().filter_map(|agent| {
                        if agent.kind != bca::agent::Kind::Codex || agent.status == bca::status::Status::Exited {
                            return None;
                        }
                        Some(search::Session { agent: &agent.name, kind: "codex", session_id: agent.session_id.as_deref()? })
                    }).collect();
                    let pending = handle.state::<search::SearchCache>().pending_questions(&sessions);
                    handle.state::<PendingQuestions>().replace(&agents, pending);
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            remotecontrol::remote_macs_load,
            remotecontrol::remote_macs_save,
            remotecontrol::remote_macs_forget,
            remote::remote_status,
            remote::remote_start,
            remote::remote_stop,
            remote::remote_configure,
            remote::remote_pair,
            remote::remote_approve,
            remote::remote_revoke,
            remote::remote_autostart,
            power_get,
            power_set,
            power_timer,
            power_lid,
            power_lid_setup,
            pty_write,
            pty_ack,
            pty_claim,
            pty_resize,
            pty_kill,
            agents_list,
            goals_get,
            search_conversations,
            codex_file_link_labels,
            cli_mismatch,
            stale_terminal_check,
            stale_terminal_restart,
            stale_terminal_dismiss,
            bot_list,
            bot_join,
            bot_leave,
            bot_save,
            bot_open,
            pm_dir,
            resources_get,
            pm_open,
            daily_dir,
            daily_open,
            models_list,
            permissions_get,
            permissions_set,
            permissions_chosen,
            guide_done_get,
            guide_done_set,
            clis::clis_detect,
            setup::setup_run,
            setup::setup_extras,
            setup::setup_open,
            setup::setup_tab_idle,
            setup::setup_node_remove,
            projectscan::projects_scan,
            ui_chinese,
            language::language_get,
            language::language_set,
            language::app_relaunch,
            agent_new,
            agent_kill,
            seen_load,
            seen_save,
            set_attention,
            notify_send,
            notify_remove,
            jev_log_tail,
            limits_get,
            limits_refresh,
            tasks_load,
            task_new,
            task_add_agent,
            task_rename,
            agent_rename,
            task_set_current,
            task_move_agent,
            task_new_with_agent,
            task_delete,
            project_reorder,
            task_reorder,
            agent_reorder,
            task_goals_get,
            task_goal_save,
            task_goal_tell,
            task_goal_assign,
            path_reveal,
            paths_resolve,
            path_open,
            file_read,
            docx_preview,
            preview::preview_allow,
            preview::preview_release,
            file_save,
            drop_save,
            app_name,
            agent_resume,
            agent_retry,
            agent_launch_failure,
            agent_reveal,
            recent_dirs,
            term_attach,
            layout_save,
            layout_load,
            clipboard_write,
            term_shift_enter,
            term_leave_scroll,
            fullscreen::fullscreen_inset,
            update::update_check,
            update::update_install,
            update::computer_helper_sync
        ])
        .build(context)
        .expect("error while building BC Agents")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit)
                && let Err(e) = app.state::<power::Power>().shutdown() {
                eprintln!("BC Agents 合盖恢复：{e}");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::{cli_notice, menu_in_chinese};
    use std::process::Command;

    #[test]
    fn the_menu_is_chinese_only_on_a_chinese_system() {
        assert!(menu_in_chinese(Some("zh-Hans-CN")) && menu_in_chinese(Some("zh-Hant-TW")));
        assert!(!menu_in_chinese(Some("en-US")) && !menu_in_chinese(Some("ja-JP")) && !menu_in_chinese(None));
    }

    #[test]
    fn only_a_cli_built_from_this_source_passes_without_a_notice() {
        assert_eq!(cli_notice("bca", bca::platform::command("echo").arg(bca::SOURCE).output()), None);
        let other = cli_notice("/x/bca", bca::platform::command("echo").arg("0000000000000000").output()).unwrap();
        assert!(other.contains("/x/bca") && other.contains("不是同一版"));
        // A CLI from before `version` existed rejects the command.
        assert!(cli_notice("bca", bca::platform::command("false").output()).unwrap().contains("不是同一版"));
        assert!(cli_notice("/no/such/bca", bca::platform::command("/no/such/bca").output()).unwrap().contains("运行不了"));
    }
}
