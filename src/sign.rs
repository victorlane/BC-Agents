//! Task sign-offs: a task's conversations record what they checked, their verdict and the commit (`bca sign`); the
//! person signs as the master from their own terminal (`bca sign --master`), confirmed by the system's device-owner
//! authentication. Each task's history is `<home>/signoffs/<task id>.jsonl`, oldest first; the last line is the task's
//! state. `bca signs` lists the histories, `bca status` and the app's Progress page show the latest of each.
//!
//! A conversation is recognized by the live pane it runs in, never by its environment: the pane must be on the
//! server this home started (`tmux-origin.json`), the caller must run under that pane's process, and the pane must
//! be the one its conversation record names. On macOS and Linux the pane's process must also have been started with
//! that conversation's `BCA_ID`; Windows keeps another process's environment out of reach, so there the record's
//! (session-qualified) pane id alone names the conversation.

use crate::agent::{self, Res, bca_home};
use crate::app_session::{read_bounded_record, write_durable_private};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

pub fn usage() -> &'static str {
    "usage: bca sign [--task TASK] [--commit HASH] [--changes] WHAT-WAS-CHECKED…\n\
     Master sign-off: bca sign --master --task TASK [options] WHAT-WAS-CHECKED…\n\
     bca signs [TASK]\n\
     Without --changes the verdict is approved. A conversation signs for its own task; a master sign-off is made \
     from your own terminal and confirmed with Touch ID or your password (macOS) or Windows Hello. The same system \
     account can edit the local history."
}

/// Where `Tmux::server_command` records the server it starts, for [`signer`].
pub const ORIGIN_FILE: &str = "tmux-origin.json";

/// The tmux server a home's conversations run on: its program, its `-L` name and (Unix) its socket path.
#[derive(Serialize, Deserialize)]
pub struct Origin {
    pub bin: PathBuf,
    pub socket: String,
    pub path: PathBuf,
}

const MAX_HISTORY: usize = 4 * 1024 * 1024;
const MAX_TASK_NAME: usize = 512;
const MAX_CHECKED: usize = 2048;

/// One printable line: not blank, at most `limit` bytes, no control or bidirectional/invisible formatting characters.
fn visible(text: &str, limit: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= limit
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn valid_commit(commit: &str) -> bool {
    (7..=40).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Deserialize)]
struct Tasks {
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
struct Task {
    id: String,
    name: String,
    #[serde(default)]
    agents: Vec<String>,
    #[serde(default = "legacy_auto_name")]
    auto_name: bool,
}

fn legacy_auto_name() -> bool {
    true
}

fn tasks(home: &Path) -> Res<Vec<Task>> {
    let bytes = match read_bounded_record(&home.join("tasks.json"), 4 * 1024 * 1024, "tasks file too large") {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut tasks = serde_json::from_slice::<Tasks>(&bytes).map_err(|e| e.to_string())?.tasks;
    let mut ids = std::collections::HashSet::new();
    for task in &mut tasks {
        if !valid_id(&task.id) || !ids.insert(task.id.clone()) {
            return Err("Invalid or duplicate task ID".into());
        }
        // Task names predate sign-offs; keep a stable, printable description.
        if !visible(&task.name, MAX_TASK_NAME) {
            task.name = task.id.clone();
        }
    }
    Ok(tasks)
}

/// An automatically named task takes its first conversation's title, as the app shows it.
fn apply_titles(tasks: &mut [Task], rows: &[crate::bridge::Row]) {
    for task in tasks.iter_mut().filter(|t| t.auto_name) {
        if let Some(title) = task.agents.iter().find_map(|name| {
            rows.iter().find(|r| r.name == *name).and_then(|row| row.member_title.as_ref()).filter(|t| visible(t, MAX_TASK_NAME))
        }) {
            task.name = title.clone();
        }
    }
}

fn named_tasks(home: &Path) -> Res<Vec<Task>> {
    let mut list = tasks(home)?;
    if list.iter().any(|t| t.auto_name) {
        apply_titles(&mut list, &crate::bridge::rows());
    }
    Ok(list)
}

/// The one task `wanted` (an ID, else a name) names among those `agent` belongs to (all tasks for the master).
fn resolve<'a>(tasks: &'a [Task], wanted: Option<&str>, agent: Option<&str>) -> Res<&'a Task> {
    if agent.is_none() && wanted.is_none() {
        return Err(usage().into());
    }
    let mut choices: Vec<_> = tasks.iter().filter(|t| agent.is_none_or(|a| t.agents.iter().any(|m| m == a))).collect();
    if let Some(wanted) = wanted {
        if tasks.iter().any(|t| t.id == wanted) {
            choices.retain(|t| t.id == wanted);
        } else {
            choices.retain(|t| t.name == wanted);
        }
    }
    match choices.as_slice() {
        [one] => Ok(one),
        [] => Err("No matching task for this signer".into()),
        _ => Err("More than one task matches. Specify its ID with --task.".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Approved,
    Changes,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct SignOff {
    at: u64,
    /// The conversation that signed; `None` for the master.
    by: Option<String>,
    task_id: String,
    task: String,
    verdict: Verdict,
    checked: String,
    commit: Option<String>,
}

impl SignOff {
    fn validate(&self, id: &str) -> Res<()> {
        if self.task_id != id
            || !valid_id(id)
            || !visible(&self.task, MAX_TASK_NAME)
            || !visible(&self.checked, MAX_CHECKED)
            || self.by.as_deref().is_some_and(|name| name.len() > 255 || !agent::is_safe_name(name))
            || self.commit.as_deref().is_some_and(|c| !valid_commit(c))
        {
            return Err("Invalid sign-off data".into());
        }
        Ok(())
    }

    fn description(&self) -> String {
        let signer = self.by.as_deref().map_or_else(|| "Master (local record)".to_string(), |a| format!("Conversation {a}"));
        let verdict = match self.verdict {
            Verdict::Approved => "approved",
            Verdict::Changes => "changes requested",
        };
        let hash = self.commit.as_ref().map(|c| format!(" @{}", c.chars().take(7).collect::<String>())).unwrap_or_default();
        format!("{signer} · {verdict} · {}{hash}", self.checked)
    }

    /// Where the task stands after this sign-off: a conversation's only waits for the master.
    fn state(&self) -> &'static str {
        match (&self.by, self.verdict) {
            (Some(_), _) => "awaiting master sign-off",
            (None, Verdict::Approved) => "signed off",
            (None, Verdict::Changes) => "changes requested",
        }
    }
}

fn history_path(home: &Path, id: &str) -> PathBuf {
    home.join("signoffs").join(format!("{id}.jsonl"))
}

fn read(home: &Path, id: &str) -> Res<Vec<SignOff>> {
    if !valid_id(id) {
        return Err("Invalid task ID".into());
    }
    let path = history_path(home, id);
    let is_link = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink());
    if path.parent().is_some_and(is_link) || is_link(&path) {
        return Err("Sign-off storage cannot be a symlink".into());
    }
    let bytes = match read_bounded_record(&path, MAX_HISTORY, "sign-off history too large") {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let data = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    if !data.is_empty() && !data.ends_with('\n') {
        return Err("Incomplete sign-off history".into());
    }
    data.lines()
        .enumerate()
        .map(|(index, line)| {
            let rec: SignOff = serde_json::from_str(line).map_err(|_| format!("Invalid sign-off history at line {}", index + 1))?;
            rec.validate(id)?;
            Ok(rec)
        })
        .collect()
}

/// Adds `rec` to its task's history under the folder's lock, after checking again that the signer belongs to the
/// task. `expected` is the history the master saw before authenticating: a sign-off added meanwhile refuses this one.
fn append(home: &Path, rec: &SignOff, expected: Option<&[SignOff]>) -> Res<()> {
    rec.validate(&rec.task_id)?;
    let dir = home.join("signoffs");
    match dir.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err("Sign-off storage cannot be a symlink".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            crate::platform::create_dir_mode(&dir, 0o700).map_err(|e| e.to_string())?;
            crate::platform::sync_dir(home).map_err(|e| e.to_string())?;
        }
        Err(e) => return Err(e.to_string()),
    }
    crate::platform::set_mode(&dir, 0o700).map_err(|e| e.to_string())?;
    let _lock = agent::lock_in(&dir)?;
    resolve(&tasks(home)?, Some(&rec.task_id), rec.by.as_deref())?;
    let mut all = read(home, &rec.task_id)?;
    if expected.is_some_and(|history| history != all) {
        return Err("Sign-offs changed during authentication. Review them and sign again.".into());
    }
    all.push(rec.clone());
    let mut out = String::new();
    for entry in all {
        out.push_str(&serde_json::to_string(&entry).map_err(|e| e.to_string())?);
        out.push('\n');
    }
    if out.len() > MAX_HISTORY {
        return Err("Sign-off history reached its size limit".into());
    }
    write_durable_private(&history_path(home, &rec.task_id), &out)
}

/// The conversation named by `BCA_ID` in a process's initial environment.
fn environment_owner(env: &[u8]) -> Option<String> {
    let value = env.split(|b| *b == 0).find_map(|v| v.strip_prefix(b"BCA_ID="))?;
    let name = std::str::from_utf8(value).ok()?;
    agent::is_safe_name(name).then(|| name.to_owned())
}

fn origin(home: &Path) -> Res<Origin> {
    let origin = match read_bounded_record(&home.join(ORIGIN_FILE), 16 * 1024, "tmux origin too large") {
        Ok(bytes) => serde_json::from_slice::<Origin>(&bytes).map_err(|e| e.to_string())?,
        // Servers started before the origin was recorded: their tmux, on the standard socket of the workbench
        // (`~/.bca`) or of the app.
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let bytes = read_bounded_record(&home.join("tmux-bin"), 4096, "tmux path too long").map_err(|e| e.to_string())?;
            let bin = PathBuf::from(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?.trim());
            let socket = if home == crate::platform::home_dir().join(".bca") { "bca" } else { "bca-app" };
            let path = PathBuf::from(format!("/tmp/tmux-{}/{socket}", crate::platform::user_id()));
            Origin { bin, socket: socket.into(), path }
        }
        Err(e) => return Err(e.to_string()),
    };
    if !origin.bin.is_absolute() || (cfg!(unix) && !origin.path.is_absolute()) {
        return Err("Invalid tmux origin".into());
    }
    Ok(origin)
}

/// `pane window pid dead` for every pane on the server, with ids as conversation records keep them.
fn list_panes(origin: &Origin) -> Res<String> {
    let mut cmd = crate::platform::command(&origin.bin);
    // psmux (Windows) is reached by its `-L` name only; tmux by its socket path, in a clean environment.
    if cfg!(windows) {
        cmd.arg("-L").arg(&origin.socket);
    } else {
        cmd.env_clear().arg("-S").arg(&origin.path);
    }
    cmd.args(["list-panes", "-a", "-F", &crate::tmux::ids("#{pane_id} #{window_id} #{pane_pid} #{pane_dead}")]);
    let limits = crate::subprocess::Limits { timeout: std::time::Duration::from_secs(3), max_bytes: 1024 * 1024, own_group: true };
    let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| e.to_string())?;
    if !out.status.is_some_and(|s| s.success()) || out.stdout_truncated {
        return Err("Could not verify the BC Agents pane".into());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// This process and its ancestors, nearest first.
fn ancestry(parents: &HashMap<u32, u32>) -> Vec<u32> {
    let mut chain = vec![std::process::id()];
    while let Some(&parent) = parents.get(chain.last().expect("never empty")) {
        if parent == 0 || chain.contains(&parent) {
            break;
        }
        chain.push(parent);
    }
    chain
}

fn record_in(home: &Path, name: &str) -> Res<agent::Agent> {
    let bytes = read_bounded_record(&home.join("agents").join(format!("{name}.json")), 1024 * 1024, "agent record too large")
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// The conversation of `home` whose live pane this process runs in.
fn signer(home: &Path) -> Res<String> {
    let origin = origin(home)?;
    let chain = ancestry(&crate::platform::parent_pids()?);
    let panes = list_panes(&origin)?;
    let mut found = None;
    for line in panes.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [pane, window, pid, "0"] = fields.as_slice() else { continue };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        if !chain.contains(&pid) {
            continue;
        }
        let owner = if cfg!(windows) {
            owner_by_pane(home, pane, window)
        } else {
            crate::platform::initial_environment(pid)
                .and_then(|env| environment_owner(&env))
                .filter(|owner| record_in(home, owner).is_ok_and(|r| r.name == *owner && r.pane_id.as_deref() == Some(pane) && r.window_id.as_deref() == Some(window)))
        };
        let Some(owner) = owner else { continue };
        if found.replace(owner).is_some() {
            return Err("Ambiguous conversation identity".into());
        }
    }
    found.ok_or_else(|| "No matching live pane".into())
}

/// Windows: the one conversation record of `home` that names this pane and window.
fn owner_by_pane(home: &Path, pane: &str, window: &str) -> Option<String> {
    let mut owners = fs::read_dir(home.join("agents")).ok()?.filter_map(|entry| {
        let name = entry.ok()?.path().file_stem()?.to_str()?.to_owned();
        let record = record_in(home, &name).ok()?;
        (agent::is_safe_name(&name) && record.name == name && record.pane_id.as_deref() == Some(pane) && record.window_id.as_deref() == Some(window))
            .then_some(name)
    });
    let owner = owners.next()?;
    owners.next().is_none().then_some(owner)
}

/// Whether this process runs in a verified conversation pane of `home`: `bca sign` without `BCA_HOME` then signs in
/// that home (the terminal workbench's) instead of the app's.
pub fn caller_in_workbench(home: &Path) -> bool {
    signer(home).is_ok()
}

/// Confirms a master sign-off with the person at the computer. Tests use a stand-in, so they never open the
/// system's dialog.
trait Authenticator {
    fn confirm(&self, reason: &str) -> Res<()>;
}

struct DeviceOwner;

impl Authenticator for DeviceOwner {
    fn confirm(&self, reason: &str) -> Res<()> {
        crate::platform::confirm_device_owner(reason)
    }
}

#[derive(Debug, PartialEq)]
struct Options {
    task: Option<String>,
    commit: Option<String>,
    master: bool,
    verdict: Verdict,
    checked: String,
}

fn parse(args: &[String]) -> Res<Options> {
    let mut opt = Options { task: None, commit: None, master: false, verdict: Verdict::Approved, checked: String::new() };
    let mut words: Vec<&str> = Vec::new();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--" => {
                words.extend(args.map(String::as_str));
                break;
            }
            "--changes" => opt.verdict = Verdict::Changes,
            "--master" => opt.master = true,
            "--task" if opt.task.is_none() => opt.task = Some(args.next().ok_or(usage())?.clone()),
            "--commit" if opt.commit.is_none() => {
                let commit = args.next().ok_or(usage())?.to_ascii_lowercase();
                if !valid_commit(&commit) {
                    return Err(format!("{commit:?} is not a commit hash (7 to 40 hexadecimal digits)"));
                }
                opt.commit = Some(commit);
            }
            _ if a.starts_with('-') => return Err(usage().into()),
            _ => words.push(a),
        }
    }
    opt.checked = words.join(" ");
    if !visible(&opt.checked, MAX_CHECKED) || (opt.master && opt.task.is_none()) {
        return Err(usage().into());
    }
    Ok(opt)
}

pub fn cmd_sign(args: &[String]) -> Res<()> {
    let opt = parse(args)?;
    let home = bca_home();
    let by = if opt.master {
        // A conversation never gets to put the master's authentication dialog in front of the person.
        if std::env::var_os("BCA_ID").is_some() || signer(&home).is_ok() {
            return Err("Use your own terminal for a master sign-off".into());
        }
        None
    } else {
        Some(signer(&home).map_err(|_| "Could not verify a conversation. For a personal sign-off use --master --task.")?)
    };
    let list = named_tasks(&home)?;
    let task = resolve(&list, opt.task.as_deref(), by.as_deref())?;
    let rec = SignOff {
        at: agent::now_secs(),
        by,
        task_id: task.id.clone(),
        task: task.name.clone(),
        checked: opt.checked,
        verdict: opt.verdict,
        commit: opt.commit,
    };
    record(&home, &rec, &DeviceOwner)?;
    crate::commands::write_report(|out| writeln!(out, "{}", rec.description()))
}

/// Approves the task conversation `name` belongs to, for a review of its work (`bca review --sign`, the app's
/// Changes tab): signed by the conversation running this when it is a verified one of that task, else by the person
/// as the master, confirmed with device-owner authentication. Returns what was recorded.
pub fn approve_task_of(home: &Path, name: &str, checked: &str, commit: Option<&str>) -> Res<String> {
    approve_with(home, name, Approval { checked, commit, in_conversation: std::env::var_os("BCA_ID").is_some() }, &DeviceOwner)
}

/// What [`approve_task_of`] records, and whether it runs inside a conversation (which never signs as the master).
struct Approval<'a> {
    checked: &'a str,
    commit: Option<&'a str>,
    in_conversation: bool,
}

fn approve_with(home: &Path, name: &str, approval: Approval, auth: &dyn Authenticator) -> Res<String> {
    let list = named_tasks(home)?;
    let task = list.iter().find(|t| t.agents.iter().any(|a| a == name)).ok_or_else(|| format!("{name} belongs to no task; there is nothing to sign off."))?;
    let by = signer(home).ok();
    match &by {
        None if approval.in_conversation => {
            return Err("Could not verify this conversation. Make a master sign-off from your own terminal or the app.".into());
        }
        Some(by) if !task.agents.contains(by) => {
            return Err(format!("{by} is not part of the task of {name}; only its conversations or the master sign it off."));
        }
        _ => {}
    }
    let rec = SignOff {
        at: agent::now_secs(),
        by,
        task_id: task.id.clone(),
        task: task.name.clone(),
        verdict: Verdict::Approved,
        checked: approval.checked.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_CHECKED / 4).collect(),
        commit: approval.commit.map(str::to_ascii_lowercase).filter(|c| valid_commit(c)),
    };
    record(home, &rec, auth)?;
    Ok(rec.description())
}

/// Writes `rec`; a master sign-off only once `auth` has confirmed it, and only onto the history shown before.
fn record(home: &Path, rec: &SignOff, auth: &dyn Authenticator) -> Res<()> {
    rec.validate(&rec.task_id)?;
    let expected = if rec.by.is_none() {
        let history = read(home, &rec.task_id)?;
        let reason = format!("Record a sign-off for \u{201c}{}\u{201d} ({}): {}", rec.task, rec.task_id, rec.description());
        auth.confirm(&reason).map_err(|e| format!("{e} No sign-off was recorded."))?;
        Some(history)
    } else {
        None
    };
    append(home, rec, expected.as_deref())
}

fn history_error(id: &str, message: &str) -> String {
    let detail = if visible(message, 512) { message } else { "Invalid record" };
    format!("Sign-offs unavailable for task {id}: {detail}")
}

/// `at` as local `YYYY-MM-DD HH:MM`, or the bare seconds when the calendar cannot say.
pub(crate) fn when(at: u64) -> String {
    i64::try_from(at).ok().and_then(|t| crate::platform::broken_down(t, true)).map_or_else(
        || at.to_string(),
        |t| format!("{:04}-{:02}-{:02} {:02}:{:02}", t.year + 1900, t.mon + 1, t.mday, t.hour, t.min),
    )
}

pub fn cmd_signs(args: &[String]) -> Res<()> {
    if args.len() > 1 {
        return Err(usage().into());
    }
    let home = bca_home();
    let list = named_tasks(&home)?;
    let selected = match args.first() {
        Some(arg) => vec![resolve(&list, Some(arg), None)?],
        None => list.iter().collect(),
    };
    let mut lines = Vec::new();
    for task in selected {
        let records = match read(&home, &task.id) {
            Ok(records) => records,
            Err(e) if !args.is_empty() => return Err(history_error(&task.id, &e)),
            Err(e) => {
                lines.push(history_error(&task.id, &e));
                continue;
            }
        };
        if records.is_empty() {
            continue;
        }
        lines.push(format!("{} ({})", task.name, task.id));
        lines.extend(records.iter().map(|s| format!("  {}  {}", when(s.at), s.description())));
    }
    let report = if lines.is_empty() { "No sign-offs yet".to_string() } else { lines.join("\n") };
    crate::commands::write_report(|out| writeln!(out, "{report}"))
}

/// Task `id`'s latest sign-off as one line (`state · signer · verdict · what was checked @commit`), or why its
/// history cannot be read; `None` when it has none.
pub fn latest(home: &Path, id: &str) -> Option<String> {
    match read(home, id) {
        Ok(history) => history.last().map(|r| format!("{} · {}", r.state(), r.description())),
        Err(e) => Some(history_error(id, &e)),
    }
}

/// `bca status`'s "Task sign-offs" section: each task's latest sign-off. Empty when there are none.
pub(crate) fn status_section(home: &Path, rows: &[crate::bridge::Row]) -> Res<String> {
    if !home.join("signoffs").try_exists().map_err(|e| e.to_string())? {
        return Ok(String::new());
    }
    let mut list = tasks(home)?;
    apply_titles(&mut list, rows);
    let lines: Vec<String> = list.iter().filter_map(|task| latest(home, &task.id).map(|line| format!("{} ({}) · {line}", task.name, task.id))).collect();
    Ok(if lines.is_empty() { String::new() } else { format!("Task sign-offs\n{}", lines.join("\n")) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn fixture(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("bca-sign-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join("tasks.json"),
            r#"{"tasks":[{"id":"t-1","name":"Game","auto_name":false,"agents":["a"]},{"id":"t-2","name":"Other","auto_name":false,"agents":["b"]}]}"#,
        )
        .unwrap();
        home
    }

    fn record_by(by: Option<&str>, verdict: Verdict) -> SignOff {
        SignOff {
            at: 100,
            by: by.map(str::to_owned),
            task_id: "t-1".into(),
            task: "Game".into(),
            checked: "Played a round".into(),
            commit: Some("1234567".into()),
            verdict,
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// Stands in for the system's dialog: answers as told and remembers what it was asked.
    struct Fake {
        approve: bool,
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl Authenticator for Fake {
        fn confirm(&self, reason: &str) -> Res<()> {
            self.asked.borrow_mut().push(reason.to_string());
            if self.approve { Ok(()) } else { Err("Not confirmed.".into()) }
        }
    }

    fn fake(approve: bool) -> Fake {
        Fake { approve, asked: Default::default() }
    }

    #[test]
    fn options_take_the_verdict_task_commit_and_the_words_checked() {
        let opt = parse(&args(&["--task", "t-1", "--commit", "ABCDEF1", "Played", "a", "round"])).unwrap();
        assert_eq!(
            opt,
            Options { task: Some("t-1".into()), commit: Some("abcdef1".into()), master: false, verdict: Verdict::Approved, checked: "Played a round".into() }
        );
        let changes = parse(&args(&["--changes", "--master", "--task", "t-1", "--", "--looks", "wrong"])).unwrap();
        assert_eq!((changes.verdict, changes.master, changes.checked.as_str()), (Verdict::Changes, true, "--looks wrong"));
        for bad in [
            &["--master", "checked"][..],
            &[][..],
            &["--task"][..],
            &["--commit", "xyz1234", "checked"][..],
            &["--commit", "123", "checked"][..],
            &["--unknown", "checked"][..],
            &["--task", "a", "--task", "b", "checked"][..],
            &["line\u{202e}reversed"][..],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_review_approves_the_task_of_the_reviewed_conversation() {
        let h = fixture("review");
        let approval = |in_conversation| Approval { checked: "Reviewed  the\nbranch", commit: Some("ABCDEF1"), in_conversation };
        let auth = fake(true);
        let said = approve_with(&h, "b", approval(false), &auth).unwrap();
        assert_eq!(said, "Master (local record) · approved · Reviewed the branch @abcdef1");
        assert_eq!(auth.asked.borrow().len(), 1, "the master confirms");
        assert_eq!(read(&h, "t-2").unwrap().len(), 1);
        assert!(approve_with(&h, "nobody", approval(false), &auth).unwrap_err().contains("belongs to no task"));
        assert!(approve_with(&h, "a", approval(true), &auth).is_err(), "an unverified conversation never signs as the master");
        assert!(approve_with(&h, "a", approval(false), &fake(false)).is_err());
        assert!(read(&h, "t-1").unwrap().is_empty());
    }

    #[test]
    fn verdicts_read_as_the_task_state() {
        assert_eq!(record_by(Some("a"), Verdict::Changes).state(), "awaiting master sign-off");
        assert_eq!(record_by(None, Verdict::Approved).state(), "signed off");
        assert_eq!(record_by(None, Verdict::Changes).state(), "changes requested");
        assert_eq!(record_by(Some("a"), Verdict::Approved).description(), "Conversation a · approved · Played a round @1234567");
        let master = SignOff { commit: Some("0123456789abcdef".into()), ..record_by(None, Verdict::Changes) };
        assert_eq!(master.description(), "Master (local record) · changes requested · Played a round @0123456");
        assert_eq!(serde_json::to_value(Verdict::Changes).unwrap(), "changes");
    }

    #[test]
    fn the_pane_owner_comes_from_bca_id_in_the_initial_environment() {
        assert_eq!(environment_owner(b"PATH=/bin\0BCA_ID=claude-x\0HOME=/h\0").as_deref(), Some("claude-x"));
        assert_eq!(environment_owner(b"XBCA_ID=claude-x\0"), None);
        assert_eq!(environment_owner(b"BCA_ID=../evil\0"), None);
        assert_eq!(environment_owner(b"PATH=/bin\0"), None);
    }

    #[test]
    fn latest_append_controls_status_even_at_the_same_time_and_on_clock_rollback() {
        let h = fixture("order");
        let user = record_by(None, Verdict::Approved);
        append(&h, &user, Some(&[])).unwrap();
        assert!(status_section(&h, &[]).unwrap().contains(&user.description()));
        let reviewer = SignOff { at: 40, ..record_by(Some("a"), Verdict::Approved) };
        append(&h, &reviewer, None).unwrap();
        assert!(status_section(&h, &[]).unwrap().contains("awaiting master sign-off"));
        assert!(append(&h, &user, Some(std::slice::from_ref(&user))).is_err());
        let reject = record_by(None, Verdict::Changes);
        append(&h, &reject, None).unwrap();
        assert!(status_section(&h, &[]).unwrap().contains("changes requested"));
        assert_eq!(latest(&h, "t-1").unwrap(), format!("changes requested · {}", reject.description()));
        assert_eq!(latest(&h, "t-2"), None);
        assert_eq!(read(&h, "t-1").unwrap(), [user, reviewer, reject]);
        fs::remove_dir_all(h).unwrap();
    }

    #[test]
    fn a_master_sign_off_is_written_only_once_the_device_owner_confirms_it() {
        let h = fixture("master");
        let master = record_by(None, Verdict::Approved);
        let refused = fake(false);
        let err = record(&h, &master, &refused).unwrap_err();
        assert!(err.contains("No sign-off was recorded"), "{err}");
        assert_eq!(read(&h, "t-1").unwrap(), []);
        let approved = fake(true);
        record(&h, &master, &approved).unwrap();
        assert_eq!(read(&h, "t-1").unwrap(), std::slice::from_ref(&master));
        assert!(approved.asked.borrow()[0].contains("\u{201c}Game\u{201d} (t-1)"));
        // A conversation's sign-off asks nobody.
        let untouched = fake(false);
        record(&h, &record_by(Some("a"), Verdict::Changes), &untouched).unwrap();
        assert!(untouched.asked.borrow().is_empty());
        assert_eq!(read(&h, "t-1").unwrap().len(), 2);
        fs::remove_dir_all(h).unwrap();
    }

    #[test]
    fn signatures_validate_membership_data_and_every_historical_record() {
        let h = fixture("membership");
        assert!(append(&h, &record_by(Some("b"), Verdict::Approved), None).is_err());
        assert!(append(&h, &SignOff { checked: "line\nbreak".into(), ..record_by(Some("a"), Verdict::Approved) }, None).is_err());
        assert!(append(&h, &SignOff { commit: Some("123456\u{96ea}".into()), ..record_by(Some("a"), Verdict::Approved) }, None).is_err());
        let valid = record_by(Some("a"), Verdict::Approved);
        append(&h, &valid, None).unwrap();
        let p = history_path(&h, "t-1");
        fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"{broken").unwrap();
        let saved = fs::read(&p).unwrap();
        assert!(read(&h, "t-1").is_err());
        assert!(status_section(&h, &[]).unwrap().contains("t-1"));
        assert!(append(&h, &valid, None).is_err());
        assert_eq!(fs::read(p).unwrap(), saved);
        fs::remove_dir_all(h).unwrap();
    }

    #[test]
    fn automatic_task_names_take_the_first_member_title() {
        let mut list = vec![Task { id: "t-a".into(), name: "Project A".into(), agents: vec!["plain".into(), "titled".into()], auto_name: true }];
        let row = |name: &str, title: Option<&str>| {
            let mut row: crate::bridge::Row = serde_json::from_value(serde_json::json!({
                "name": name, "kind": "other", "title": name, "task": null, "task_id": null, "task_title": null,
                "status": "idle", "since": 1, "last_message": null, "cwd": "/tmp", "progress": null, "progress_error": null
            }))
            .unwrap();
            row.member_title = title.map(Into::into);
            row
        };
        apply_titles(&mut list, &[row("plain", None), row("titled", Some("Design review"))]);
        assert_eq!(list[0].name, "Design review");
    }

    #[test]
    fn concurrent_signers_publish_complete_private_history() {
        let h = Arc::new(fixture("writers"));
        let workers: Vec<_> = (0..12)
            .map(|i| {
                let h = Arc::clone(&h);
                std::thread::spawn(move || {
                    append(&h, &SignOff { checked: format!("round {i}"), ..record_by(Some("a"), Verdict::Approved) }, None).unwrap()
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(read(&h, "t-1").unwrap().len(), 12);
        #[cfg(unix)]
        {
            let mode = |p: &Path| crate::platform::mode_of(&fs::metadata(p).unwrap()) & 0o777;
            assert_eq!(mode(&h.join("signoffs")), 0o700);
            assert_eq!(mode(&history_path(&h, "t-1")), 0o600);
        }
        fs::remove_dir_all(h.as_ref()).unwrap();
    }
}
