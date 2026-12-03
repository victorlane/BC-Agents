//! Task sources: where a project's work items come from, so one can be started as a BC Agents task.
//!
//! A source is an MCP server (one of BC Agents' own, `mcp.rs`) plus a mapping: which tool lists items, which gets
//! one, which updates its status and which comments, and which fields of their results are the item's id, title,
//! status, assignee, link, body and labels. Two presets need no mapping:
//! - **Kaneo**: its MCP server (`list_tasks`, `get_task`, `update_task_status`, `create_task_comment`).
//! - **GitHub**: issues through the `gh` CLI (`BCA_GH` in tests), which already holds the user's sign-in, so no MCP
//!   server or token is needed. In progress is a label (optional); done closes the issue.
//!
//! Stored in `<home>/sources.json`. Credentials stay with the MCP server's configuration or with `gh`.
//! Started items are recorded in `<home>/sources/started.json` (task, conversation, branch, link back), and the
//! item's text waits in `<home>/sources/pending/` until the app delivers it as the conversation's first message.

use crate::mcp_client::{Session, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Kaneo,
    Github,
    /// Any MCP server, mapped by hand.
    Mcp,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Kaneo => "Kaneo",
            Kind::Github => "GitHub",
            Kind::Mcp => "Generic MCP",
        }
    }
}

/// One tool call: the tool and its arguments. String values may say `{id}`, `{status}` and `{comment}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub args: Map<String, Value>,
}

impl Call {
    fn new(tool: &str, args: Value) -> Call {
        Call { tool: tool.to_string(), args: args.as_object().cloned().unwrap_or_default() }
    }
}

/// Where each part of an item is in a tool's result: a dotted path (`assignee.name`); through an array it takes
/// every element's value (`labels.name`). Empty: the item has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fields {
    pub id: String,
    pub title: String,
    pub status: String,
    pub assignee: String,
    pub link: String,
    pub body: String,
    pub labels: String,
}

impl Default for Fields {
    fn default() -> Self {
        Fields {
            id: "id".into(),
            title: "title".into(),
            status: "status".into(),
            assignee: "assignee".into(),
            link: "url".into(),
            body: "description".into(),
            labels: "labels".into(),
        }
    }
}

fn closed_default() -> Vec<String> {
    ["done", "closed", "completed", "complete", "canceled", "cancelled", "resolved"].map(String::from).to_vec()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub kind: Kind,
    /// The BC Agents MCP server it reads (Kaneo, Generic MCP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// GitHub: `owner/name`; none means the project's own repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The projects it belongs to; none means every project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<Call>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get: Option<Call>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Call>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<Call>,
    #[serde(default)]
    pub fields: Fields,
    /// The status an item moves to when it is started; none leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_status: Option<String>,
    /// The status it moves to when its branch is merged; none leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_status: Option<String>,
    /// Comment with the branch when it is started.
    #[serde(default)]
    pub comment_on_start: bool,
    /// Comment when it is merged.
    #[serde(default)]
    pub comment_on_done: bool,
    /// Statuses that are not open: their items are not listed.
    #[serde(default = "closed_default")]
    pub closed: Vec<String>,
}

impl Source {
    fn bare(name: &str, kind: Kind) -> Source {
        Source {
            name: name.to_string(),
            kind,
            server: None,
            repo: None,
            projects: Vec::new(),
            list: None,
            get: None,
            status: None,
            comment: None,
            fields: Fields::default(),
            started_status: None,
            done_status: None,
            comment_on_start: false,
            comment_on_done: false,
            closed: closed_default(),
        }
    }

    /// The Kaneo preset on BC Agents' MCP server `server`, listing the tasks of Kaneo project `project_id`.
    pub fn kaneo(name: &str, server: &str, project_id: &str) -> Source {
        Source {
            server: Some(server.to_string()),
            list: Some(Call::new("list_tasks", json!({ "projectId": project_id }))),
            get: Some(Call::new("get_task", json!({ "taskId": "{id}" }))),
            status: Some(Call::new("update_task_status", json!({ "taskId": "{id}", "status": "{status}" }))),
            comment: Some(Call::new("create_task_comment", json!({ "taskId": "{id}", "content": "{comment}" }))),
            fields: Fields { assignee: "assigneeName".into(), link: String::new(), labels: "labels.name".into(), ..Fields::default() },
            started_status: Some("in-progress".into()),
            done_status: Some("done".into()),
            comment_on_start: true,
            comment_on_done: true,
            ..Source::bare(name, Kind::Kaneo)
        }
    }

    /// The GitHub preset: issues of `repo`, or of the project's own repository.
    pub fn github(name: &str, repo: Option<&str>) -> Source {
        Source {
            repo: repo.map(str::to_string).filter(|r| !r.trim().is_empty()),
            fields: Fields {
                id: "number".into(),
                status: "state".into(),
                assignee: "assignees.login".into(),
                body: "body".into(),
                labels: "labels.name".into(),
                ..Fields::default()
            },
            done_status: Some("closed".into()),
            comment_on_start: true,
            comment_on_done: true,
            ..Source::bare(name, Kind::Github)
        }
    }

    /// A Generic MCP source on `server` with the mapping guessed from its tools; the user confirms or changes it.
    pub fn suggest(name: &str, server: &str, tools: &[Tool]) -> Source {
        let find = |good: &dyn Fn(&str) -> bool| tools.iter().find(|t| good(&t.name.to_lowercase()));
        let thing = |n: &str| ["task", "issue", "item", "ticket", "card", "todo"].iter().any(|t| n.contains(t));
        let list = find(&|n| n.starts_with("list") && thing(n)).or_else(|| find(&|n| n.starts_with("list") || n.starts_with("search")));
        let get = find(&|n| n.starts_with("get") && thing(n) && !n.contains("comment")).or_else(|| find(&|n| n.starts_with("get") || n.starts_with("read")));
        let status = find(&|n| (n.contains("status") || n.contains("move") || n.contains("transition")) && !n.starts_with("list") && !n.starts_with("get"));
        let comment = find(&|n| n.contains("comment") && (n.contains("create") || n.contains("add") || n.contains("post")));
        let call = |tool: Option<&Tool>| tool.map(|t| Call { tool: t.name.clone(), args: suggested_args(&t.input_schema) });
        Source {
            server: Some(server.to_string()),
            list: call(list),
            get: call(get),
            status: call(status),
            comment: call(comment),
            ..Source::bare(name, Kind::Mcp)
        }
    }

    /// Whether it belongs to the project an agent in `dir` works in (`root`: that repository's main checkout).
    pub fn applies_to(&self, root: &Path, dir: &Path) -> bool {
        self.projects.is_empty() || self.projects.iter().any(|p| crate::mcp::in_project(Path::new(p), root, dir))
    }
}

/// The required arguments of a tool, filled with the placeholder that fits each name; others are left empty for
/// the user to fill.
pub fn suggested_args(schema: &Value) -> Map<String, Value> {
    let mut args = Map::new();
    for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let lower = name.to_lowercase();
        let value = if lower == "id" || lower.ends_with("id") || lower.contains("number") {
            "{id}"
        } else if lower.contains("status") || lower.contains("state") || lower.contains("column") {
            "{status}"
        } else if ["comment", "content", "body", "text", "message"].iter().any(|w| lower.contains(w)) {
            "{comment}"
        } else {
            ""
        };
        args.insert(name.to_string(), Value::String(value.to_string()));
    }
    args
}

/// A work item, as the Tasks panel shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub status: String,
    pub assignee: String,
    pub link: String,
    pub body: String,
    pub labels: Vec<String>,
}

impl Item {
    /// Whether it passes the panel's filters: each is a case-insensitive part of its field; empty passes.
    pub fn matches(&self, status: &str, assignee: &str, label: &str) -> bool {
        let has = |field: &str, want: &str| want.trim().is_empty() || field.to_lowercase().contains(&want.trim().to_lowercase());
        has(&self.status, status) && has(&self.assignee, assignee) && (label.trim().is_empty() || self.labels.iter().any(|l| has(l, label)))
    }
}

/// Every value at `path` in `value`, as text.
pub fn values_at(value: &Value, path: &str) -> Vec<String> {
    if path.is_empty() {
        return Vec::new();
    }
    let mut current = vec![value];
    for part in path.split('.') {
        current = current
            .into_iter()
            .flat_map(|v| match v {
                Value::Array(items) => items.iter().filter_map(|i| i.get(part)).collect::<Vec<_>>(),
                other => other.get(part).into_iter().collect(),
            })
            .collect();
    }
    current
        .into_iter()
        .flat_map(|v| match v {
            Value::Array(items) => items.iter().collect::<Vec<_>>(),
            other => vec![other],
        })
        .filter_map(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        })
        .collect()
}

/// The item a result row describes, through `fields`.
pub fn item_of(row: &Value, fields: &Fields) -> Item {
    let one = |path: &str| values_at(row, path).join(", ");
    Item {
        id: one(&fields.id),
        title: one(&fields.title),
        status: one(&fields.status),
        assignee: one(&fields.assignee),
        link: one(&fields.link),
        body: one(&fields.body),
        labels: values_at(row, &fields.labels),
    }
}

/// The rows of a list result: the result itself when it is an array, else its first array under a usual key
/// (`data`, `tasks`, `items`, `issues`, `results`, `nodes`), else its first array at all.
pub fn rows(result: &Value) -> Vec<Value> {
    match result {
        Value::Array(rows) => rows.clone(),
        Value::Object(map) => ["data", "tasks", "items", "issues", "results", "nodes"]
            .iter()
            .find_map(|k| map.get(*k).filter(|v| v.is_array() || v.is_object()).map(rows))
            .filter(|r| !r.is_empty())
            .or_else(|| map.values().find(|v| v.is_array()).map(rows))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// `args` with `{id}`, `{status}` and `{comment}` filled in.
fn fill(args: &Map<String, Value>, id: &str, status: &str, comment: &str) -> Value {
    fn walk(v: &Value, id: &str, status: &str, comment: &str) -> Value {
        match v {
            Value::String(s) => Value::String(s.replace("{id}", id).replace("{status}", status).replace("{comment}", comment)),
            Value::Array(a) => Value::Array(a.iter().map(|x| walk(x, id, status, comment)).collect()),
            Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), walk(x, id, status, comment))).collect()),
            other => other.clone(),
        }
    }
    walk(&Value::Object(args.clone()), id, status, comment)
}

// ---- Storage ----------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct File {
    #[serde(default)]
    pub sources: Vec<Source>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join("sources.json")
}

/// # Errors
/// When the file cannot be read or parsed; a missing file has no sources.
pub fn load(home: &Path) -> Result<File, String> {
    match std::fs::read_to_string(path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not valid: {e}", path(home).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(format!("Cannot read {}: {e}", path(home).display())),
    }
}

/// # Errors
/// When the file cannot be written.
pub fn save(home: &Path, file: &File) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| format!("Cannot create {}: {e}", home.display()))?;
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&path(home), &text)
}

/// Adds `source`, or replaces the one of its name.
///
/// # Errors
/// When its name is empty, its MCP server is not one of BC Agents' own, it has no way to list items, or the file
/// cannot be read or written.
pub fn upsert(home: &Path, source: Source) -> Result<(), String> {
    if source.name.trim().is_empty() {
        return Err("The source needs a name".into());
    }
    if source.kind != Kind::Github {
        let server = source.server.as_deref().ok_or("Pick the MCP server it reads")?;
        if !crate::mcp::load(home)?.servers.iter().any(|s| s.name == server) {
            return Err(format!("No MCP server named {server}; add it under MCP Servers first"));
        }
        if source.list.as_ref().is_none_or(|c| c.tool.trim().is_empty()) {
            return Err("Pick the tool that lists items".into());
        }
    }
    let mut file = load(home)?;
    match file.sources.iter_mut().find(|s| s.name == source.name) {
        Some(old) => *old = source,
        None => file.sources.push(source),
    }
    save(home, &file)
}

/// # Errors
/// When there is no such source or the file cannot be read or written.
pub fn remove(home: &Path, name: &str) -> Result<(), String> {
    let mut file = load(home)?;
    let before = file.sources.len();
    file.sources.retain(|s| s.name != name);
    if before == file.sources.len() {
        return Err(format!("No task source named {name}"));
    }
    save(home, &file)
}

/// # Errors
/// When there is no such source or the file cannot be read.
pub fn find(home: &Path, name: &str) -> Result<Source, String> {
    load(home)?.sources.into_iter().find(|s| s.name == name).ok_or_else(|| format!("No task source named {name}"))
}

/// The MCP servers the task sources of an agent's project need (`mcp::for_dir_in` adds them).
pub fn servers_for(home: &Path, root: &Path, dir: &Path) -> Vec<String> {
    load(home)
        .unwrap_or_default()
        .sources
        .iter()
        .filter(|s| s.kind != Kind::Github && s.applies_to(root, dir))
        .filter_map(|s| s.server.clone())
        .collect()
}

// ---- Reading and moving items -----------------------------------------------------------------------------------

/// A source's MCP server, started.
fn session(home: &Path, source: &Source) -> Result<Session, String> {
    let name = source.server.as_deref().ok_or_else(|| format!("{} has no MCP server", source.name))?;
    let file = crate::mcp::load(home)?;
    let server = file.servers.iter().find(|s| s.name == name).ok_or_else(|| format!("No MCP server named {name}"))?;
    Session::open(&server.transport.expanded()?)
}

const GH_TIMEOUT: Duration = Duration::from_secs(30);
const GH_FIELDS: &str = "number,title,state,assignees,labels,url,body";

fn gh(source: &Source, dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut all: Vec<&str> = args.to_vec();
    if let Some(repo) = source.repo.as_deref() {
        all.extend(["--repo", repo]);
    }
    crate::branch::must(&crate::branch::gh_program(), dir, &all, GH_TIMEOUT)
}

/// The source's open items for the project in `dir`.
///
/// # Errors
/// When the server or `gh` cannot be reached, or the source cannot list.
pub fn items(home: &Path, source: &Source, dir: &Path) -> Result<Vec<Item>, String> {
    let result = match source.kind {
        Kind::Github => {
            let out = gh(source, dir, &["issue", "list", "--state", "open", "--limit", "100", "--json", GH_FIELDS])?;
            serde_json::from_str(&out).map_err(|e| format!("gh issue list: {e}"))?
        }
        _ => {
            let list = source.list.as_ref().ok_or("This source has no tool that lists items")?;
            session(home, source)?.call(&list.tool, fill(&list.args, "", "", ""))?
        }
    };
    let closed: Vec<String> = source.closed.iter().map(|c| c.to_lowercase()).collect();
    Ok(rows(&result)
        .iter()
        .map(|row| item_of(row, &source.fields))
        .filter(|i| !i.id.is_empty() && !closed.contains(&i.status.to_lowercase()))
        .collect())
}

/// One item, read fresh (its full body); a source without a get tool finds it in its list.
///
/// # Errors
/// When it cannot be read, or there is no such item.
pub fn item(home: &Path, source: &Source, id: &str, dir: &Path) -> Result<Item, String> {
    let found = match (source.kind, &source.get) {
        (Kind::Github, _) => {
            let out = gh(source, dir, &["issue", "view", id, "--json", GH_FIELDS])?;
            item_of(&serde_json::from_str(&out).map_err(|e| format!("gh issue view: {e}"))?, &source.fields)
        }
        (_, Some(get)) => {
            let result = session(home, source)?.call(&get.tool, fill(&get.args, id, "", ""))?;
            let row = rows(&result).into_iter().next().filter(|_| result.get(&source.fields.id).is_none()).unwrap_or(result);
            item_of(&row, &source.fields)
        }
        (_, None) => items(home, source, dir)?.into_iter().find(|i| i.id == id).unwrap_or_default(),
    };
    if found.id.is_empty() && found.title.is_empty() {
        return Err(format!("{} has no item {id}", source.name));
    }
    Ok(Item { id: if found.id.is_empty() { id.to_string() } else { found.id }, ..found })
}

/// When a status move happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    Started,
    Merged,
}

/// Moves item `id` as the source's settings say for `moment`, with `note` as its comment when they ask for one.
/// Returns what was done, for the user.
///
/// # Errors
/// When the server or `gh` refuses.
pub fn moved(home: &Path, source: &Source, id: &str, moment: Moment, note: &str, dir: &Path) -> Result<Vec<String>, String> {
    let (status, comment) = match moment {
        Moment::Started => (source.started_status.as_deref(), source.comment_on_start),
        Moment::Merged => (source.done_status.as_deref(), source.comment_on_done),
    };
    let status = status.filter(|s| !s.trim().is_empty());
    let mut done = Vec::new();
    if source.kind == Kind::Github {
        if comment {
            gh(source, dir, &["issue", "comment", id, "--body", note])?;
            done.push("commented".to_string());
        }
        match (moment, status) {
            (Moment::Merged, Some(_)) => {
                gh(source, dir, &["issue", "close", id])?;
                done.push("closed it".to_string());
            }
            // GitHub issues have no In progress: a label stands for it.
            (Moment::Started, Some(label)) => {
                gh(source, dir, &["issue", "edit", id, "--add-label", label])?;
                done.push(format!("labelled it {label}"));
            }
            _ => {}
        }
        return Ok(done);
    }
    let calls: Vec<(&Call, &str)> = [
        source.status.as_ref().zip(status).map(|(c, s)| (c, s)),
        source.comment.as_ref().filter(|_| comment).map(|c| (c, "")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if calls.is_empty() {
        return Ok(done);
    }
    let mut session = session(home, source)?;
    for (call, status) in calls {
        session.call(&call.tool, fill(&call.args, id, status, note))?;
        done.push(if status.is_empty() { "commented".to_string() } else { format!("moved it to {status}") });
    }
    Ok(done)
}

/// The first message of the conversation that works on `item`.
pub fn prompt(source: &Source, item: &Item) -> String {
    let mut text = format!("Work on this item from {} ({} {})", source.name, source.kind.label(), item.id);
    if !item.link.is_empty() {
        text.push_str(&format!(", {}", item.link));
    }
    text.push_str(&format!(":\n\n# {}\n", item.title));
    if !item.body.trim().is_empty() {
        text.push_str(&format!("\n{}\n", item.body.trim()));
    }
    if let Some(server) = source.server.as_deref() {
        text.push_str(&format!("\nThe MCP server {server} can read this item (id {}) if you need more.", item.id));
    }
    text.push_str("\nCommit your work on this branch when it is done.");
    text
}

/// The task, worktree and branch name for `item`: its id and title.
pub fn task_name(item: &Item) -> String {
    let id = item.id.trim_start_matches('#');
    let name = format!("{id} {}", item.title);
    name.chars().take(60).collect::<String>().trim().to_string()
}

// ---- Started items ----------------------------------------------------------------------------------------------

/// An item started as a task: the link back from the task (and its conversation) to the item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub source: String,
    pub item: String,
    pub title: String,
    #[serde(default)]
    pub link: String,
    pub project: String,
    /// The conversation that works on it.
    pub agent: String,
    /// Its task in the app; none when it was started from the command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub at: u64,
    /// Its branch was merged and the item moved on.
    #[serde(default)]
    pub done: bool,
}

fn started_path(home: &Path) -> PathBuf {
    home.join("sources").join("started.json")
}

pub fn started(home: &Path) -> Vec<Started> {
    std::fs::read_to_string(started_path(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Changes the started list with `change` and saves it.
///
/// # Errors
/// When it cannot be written.
pub fn edit_started(home: &Path, change: impl FnOnce(&mut Vec<Started>)) -> Result<(), String> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = started(home);
    change(&mut list);
    let file = started_path(home);
    std::fs::create_dir_all(file.parent().unwrap_or(home)).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&file, &serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?)
}

fn pending_dir(home: &Path) -> PathBuf {
    home.join("sources").join("pending")
}

/// Keeps `text` until the app delivers it as conversation `agent`'s first message.
///
/// # Errors
/// When it cannot be written.
pub fn queue_prompt(home: &Path, agent: &str, text: &str) -> Result<(), String> {
    crate::agent::check_name(agent)?;
    std::fs::create_dir_all(pending_dir(home)).map_err(|e| e.to_string())?;
    crate::app_session::write_atomic(&pending_dir(home).join(format!("{agent}.txt")), text)
}

/// The first messages still waiting: conversation, text, and how long ago it was queued.
pub fn pending_prompts(home: &Path) -> Vec<(String, String, Duration)> {
    let Ok(entries) = std::fs::read_dir(pending_dir(home)) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.strip_suffix(".txt")?.to_string();
            let text = std::fs::read_to_string(e.path()).ok()?;
            let age = e.metadata().ok()?.modified().ok()?.elapsed().unwrap_or_default();
            Some((name, text, age))
        })
        .collect()
}

pub fn clear_prompt(home: &Path, agent: &str) {
    let _ = std::fs::remove_file(pending_dir(home).join(format!("{agent}.txt")));
}

/// The bookkeeping after `agent` was started on `item`: the link back, its first message queued, the item moved to
/// its started status (with a comment naming the branch). Returns what was done to the item; a refused move is
/// reported, not an error, since the work has started either way.
pub fn begin(home: &Path, source: &Source, item: &Item, project: &str, agent: &str, task: Option<&str>, branch: &str) -> Result<String, String> {
    let entry = Started {
        source: source.name.clone(),
        item: item.id.clone(),
        title: item.title.clone(),
        link: item.link.clone(),
        project: project.to_string(),
        agent: agent.to_string(),
        task: task.map(str::to_string),
        branch: branch.to_string(),
        at: crate::agent::now_secs(),
        done: false,
    };
    edit_started(home, |list| list.push(entry))?;
    queue_prompt(home, agent, &prompt(source, item))?;
    let where_ = if branch.is_empty() { "BC Agents".to_string() } else { format!("branch {branch}") };
    let note = format!("Started in BC Agents ({agent}) on {where_}.");
    Ok(match moved(home, source, &item.id, Moment::Started, &note, Path::new(project)) {
        Ok(done) if done.is_empty() => String::new(),
        Ok(done) => format!("{} {}: {}.", source.name, item.id, done.join(", ")),
        Err(e) => format!("{} {} was not updated: {e}", source.name, item.id),
    })
}

/// After conversation `agent` (of task `task`) had its branch merged: each item started there moves to its done
/// status. Returns what was done, for the user.
pub fn merged(home: &Path, agent: &str, task: Option<&str>, said: &str) -> String {
    let open: Vec<Started> =
        started(home).into_iter().filter(|s| !s.done && (s.agent == agent || (task.is_some() && s.task.as_deref() == task))).collect();
    let mut report = Vec::new();
    for entry in open {
        let result = find(home, &entry.source).and_then(|source| {
            let note = format!("Merged in BC Agents: {said}");
            moved(home, &source, &entry.item, Moment::Merged, &note, Path::new(&entry.project))
        });
        match result {
            Ok(done) => {
                let _ = edit_started(home, |list| {
                    list.iter_mut().filter(|s| s.source == entry.source && s.item == entry.item).for_each(|s| s.done = true);
                });
                if !done.is_empty() {
                    report.push(format!("{} {}: {}.", entry.source, entry.item, done.join(", ")));
                }
            }
            Err(e) => report.push(format!("{} {} was not updated: {e}", entry.source, entry.item)),
        }
    }
    report.join(" ")
}

// ---- bca source -------------------------------------------------------------------------------------------------

pub const USAGE: &str = "usage: bca source <command>
  list [--json]                  the task sources and where each applies
  add <name> --kaneo --server <mcp server> --project-id <Kaneo project id> [--for DIR]
  add <name> --kaneo --url <Kaneo MCP address> [--header 'K: V']... --project-id <id> [--for DIR]
                                 (adds the MCP server <name> too)
  add <name> --github [--repo owner/name] [--for DIR]
                                 issues through the gh CLI and its sign-in
  add <name> --mcp <server> [--list TOOL] [--get TOOL] [--status TOOL] [--comment TOOL]
          [--arg list.KEY=VALUE]... [--field id=PATH]... [--for DIR]
                                 any MCP server; without --list the mapping is suggested from its tools
  remove <name>
  items <source> [--status S] [--assignee A] [--label L] [--json] [--dir DIR]
                                 its open items
  start <source> <item> [--agent claude|codex] [--dir DIR]
                                 a conversation in a worktree named after the item, which gets its title and body
                                 as its first message once the BC Agents app delivers it";

pub fn run(args: &[String]) -> Result<(), String> {
    let home = crate::agent::bca_home();
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    let value_of = |flag: &str| rest.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    let values_of = |flag: &str| rest.windows(2).filter(|w| w[0] == flag).map(|w| w[1].clone()).collect::<Vec<_>>();
    let flag = |f: &str| rest.iter().any(|a| a == f);
    let dir = || -> Result<PathBuf, String> {
        let d = value_of("--dir").map(PathBuf::from).map_or_else(|| std::env::current_dir().map_err(|e| e.to_string()), Ok)?;
        crate::platform::canonicalize(&d).map_err(|e| format!("{} is not usable: {e}", d.display()))
    };
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "list" | "ls" => {
            let file = load(&home)?;
            if flag("--json") {
                println!("{}", serde_json::to_string_pretty(&file.sources).map_err(|e| e.to_string())?);
                return Ok(());
            }
            if file.sources.is_empty() {
                println!("No task sources (bca source add).");
            }
            for s in &file.sources {
                let via = match s.kind {
                    Kind::Github => format!("gh, {}", s.repo.as_deref().unwrap_or("the project's repository")),
                    _ => format!("MCP server {}", s.server.as_deref().unwrap_or("?")),
                };
                let scope = if s.projects.is_empty() { "every project".to_string() } else { s.projects.join(", ") };
                println!("  {}  {} ({via}); {scope}", s.name, s.kind.label());
            }
            Ok(())
        }
        "add" => {
            let name = rest.first().filter(|n| !n.starts_with('-')).ok_or(USAGE)?.clone();
            let projects = values_of("--for").iter().map(|d| {
                let d = crate::platform::canonicalize(d).map_err(|e| format!("{d} is not usable: {e}"))?;
                Ok(crate::hindsight::project_root(&d).to_string_lossy().into_owned())
            }).collect::<Result<Vec<String>, String>>()?;
            let mut source = if flag("--github") {
                Source::github(&name, value_of("--repo").as_deref())
            } else if flag("--kaneo") {
                let project_id = value_of("--project-id").ok_or("--kaneo needs --project-id (the Kaneo project whose tasks to list)")?;
                let server = match (value_of("--server"), value_of("--url")) {
                    (Some(server), None) => server,
                    (None, Some(url)) => {
                        let headers = values_of("--header").iter().map(|h| {
                            let (k, v) = h.split_once(':').ok_or_else(|| format!("{h:?} is not 'Name: value'"))?;
                            Ok((k.trim().to_string(), v.trim().to_string()))
                        }).collect::<Result<_, String>>()?;
                        let transport = crate::mcp::Transport::Http { url, headers };
                        crate::mcp::upsert(&home, crate::mcp::Managed { name: name.clone(), transport, all_projects: false, projects: Vec::new(), off_in: Vec::new(), summary: String::new(), source: None })?;
                        name.clone()
                    }
                    _ => return Err("--kaneo needs --server <an MCP server of bca mcp list> or --url <its address>".into()),
                };
                Source::kaneo(&name, &server, &project_id)
            } else if let Some(server) = value_of("--mcp") {
                generic(&home, &name, &server, rest)?
            } else {
                return Err(format!("Say which kind: --kaneo, --github or --mcp <server>\n{USAGE}"));
            };
            source.projects = projects;
            upsert(&home, source.clone())?;
            println!("Added {name} ({}).", source.kind.label());
            if source.kind == Kind::Mcp {
                println!("{}", serde_json::to_string_pretty(&source).map_err(|e| e.to_string())?);
            }
            Ok(())
        }
        "remove" | "rm" => {
            let name = rest.first().ok_or(USAGE)?;
            remove(&home, name)?;
            println!("Removed {name}.");
            Ok(())
        }
        "items" => {
            let source = find(&home, rest.first().ok_or(USAGE)?)?;
            let (status, assignee, label) = (value_of("--status").unwrap_or_default(), value_of("--assignee").unwrap_or_default(), value_of("--label").unwrap_or_default());
            let list: Vec<Item> = items(&home, &source, &dir()?)?.into_iter().filter(|i| i.matches(&status, &assignee, &label)).collect();
            if flag("--json") {
                println!("{}", serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?);
                return Ok(());
            }
            if list.is_empty() {
                println!("No open items.");
            }
            for i in &list {
                let who = if i.assignee.is_empty() { String::new() } else { format!("  @{}", i.assignee) };
                println!("  {}  [{}]  {}{who}", i.id, i.status, i.title);
            }
            Ok(())
        }
        "start" => {
            let (Some(name), Some(id)) = (rest.first(), rest.get(1)) else { return Err(USAGE.into()) };
            let source = find(&home, name)?;
            let project = dir()?;
            let item = item(&home, &source, id, &project)?;
            let agent_cmd = value_of("--agent").unwrap_or_else(|| "claude".into());
            if !matches!(agent_cmd.as_str(), "claude" | "codex") {
                return Err("The item's text is delivered to Claude Code or Codex: --agent claude or --agent codex".into());
            }
            let cfg = crate::app_session::cli_config();
            let place = crate::branch::Place::Worktree { task: Some(task_name(&item)) };
            let agent = crate::app_session::create_agent_placed(&cfg, &agent_cmd, &project.to_string_lossy(), None, None, &[], &place)?;
            let branch = crate::agent::load(&agent)?
                .and_then(|r| crate::workspace::value(Path::new(&r.cwd), &["branch", "--show-current"]).ok())
                .unwrap_or_default();
            let said = begin(&home, &source, &item, &project.to_string_lossy(), &agent, None, &branch)?;
            println!("Started {agent} on {} {}{}.", source.name, item.id, if branch.is_empty() { String::new() } else { format!(" (branch {branch})") });
            if !said.is_empty() {
                println!("{said}");
            }
            println!("Its first message waits until the BC Agents app delivers it.");
            Ok(())
        }
        other => Err(format!("Unknown command bca source {other}\n{USAGE}")),
    }
}

/// A Generic MCP source from `bca source add --mcp`: the mapping given, else the one suggested from its tools.
fn generic(home: &Path, name: &str, server: &str, rest: &[String]) -> Result<Source, String> {
    let given = |flag: &str| rest.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    let mut source = if given("--list").is_some() {
        Source { server: Some(server.to_string()), ..Source::bare(name, Kind::Mcp) }
    } else {
        let managed = crate::mcp::load(home)?;
        let transport = &managed.servers.iter().find(|s| s.name == server).ok_or_else(|| format!("No MCP server named {server}"))?.transport;
        let tools = crate::mcp_client::test(&transport.expanded()?)?.tools;
        Source::suggest(name, server, &tools)
    };
    for (flag, slot) in [("--list", &mut source.list), ("--get", &mut source.get), ("--status", &mut source.status), ("--comment", &mut source.comment)] {
        if let Some(tool) = given(flag) {
            *slot = Some(Call { tool, args: Map::new() });
        }
    }
    for pair in rest.windows(2).filter(|w| w[0] == "--arg").map(|w| &w[1]) {
        let (key, value) = pair.split_once('=').ok_or_else(|| format!("{pair:?} is not CALL.KEY=VALUE"))?;
        let (call, key) = key.split_once('.').ok_or_else(|| format!("{pair:?}: say list., get., status. or comment."))?;
        let slot = match call {
            "list" => &mut source.list,
            "get" => &mut source.get,
            "status" => &mut source.status,
            "comment" => &mut source.comment,
            other => return Err(format!("{other} is not list, get, status or comment")),
        };
        slot.as_mut().ok_or_else(|| format!("{call} has no tool yet"))?.args.insert(key.to_string(), Value::String(value.to_string()));
    }
    for pair in rest.windows(2).filter(|w| w[0] == "--field").map(|w| &w[1]) {
        let (field, path) = pair.split_once('=').ok_or_else(|| format!("{pair:?} is not FIELD=PATH"))?;
        let f = &mut source.fields;
        let slot = match field {
            "id" => &mut f.id,
            "title" => &mut f.title,
            "status" => &mut f.status,
            "assignee" => &mut f.assignee,
            "link" => &mut f.link,
            "body" => &mut f.body,
            "labels" => &mut f.labels,
            other => return Err(format!("{other} is not id, title, status, assignee, link, body or labels")),
        };
        *slot = path.to_string();
    }
    Ok(source)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::mcp::{Managed, Transport};
    use crate::mcp_client::tests::fake;

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-sources-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::platform::canonicalize(&dir).unwrap()
    }

    fn with_fake_server(home: &Path, log: &Path) {
        let transport = fake(&[("FAKE_MCP_LOG", &log.to_string_lossy())]);
        crate::mcp::upsert(home, Managed { name: "kaneo".into(), transport, all_projects: false, projects: vec![], off_in: vec![], summary: String::new(), source: None }).unwrap();
    }

    #[test]
    fn paths_reach_into_objects_and_across_arrays() {
        let row = json!({"number": 7, "assignees": [{"login": "a"}, {"login": "b"}], "labels": [{"name": "bug"}], "assignee": {"name": "Ann"}, "tags": ["x", "y"]});
        assert_eq!(values_at(&row, "number"), ["7"]);
        assert_eq!(values_at(&row, "assignees.login"), ["a", "b"]);
        assert_eq!(values_at(&row, "assignee.name"), ["Ann"]);
        assert_eq!(values_at(&row, "tags"), ["x", "y"]);
        assert!(values_at(&row, "").is_empty() && values_at(&row, "missing.x").is_empty());
        assert_eq!(rows(&json!({"pagination": {}, "data": [1, 2]})), [json!(1), json!(2)]);
        assert_eq!(rows(&json!({"whatever": [3]})), [json!(3)]);
        assert_eq!(rows(&json!([4])), [json!(4)]);
    }

    #[test]
    fn a_mapping_is_suggested_from_the_tools() {
        let tool = |name: &str, required: &[&str]| Tool { name: name.into(), description: String::new(), input_schema: json!({"required": required}) };
        let tools = [
            tool("whoami", &[]),
            tool("list_projects", &["workspaceId"]),
            tool("list_tasks", &["projectId"]),
            tool("get_task", &["taskId"]),
            tool("list_task_comments", &["taskId"]),
            tool("update_task_status", &["taskId", "status"]),
            tool("create_task_comment", &["taskId", "content"]),
        ];
        let s = Source::suggest("k", "kaneo", &tools);
        assert_eq!(s.list.as_ref().unwrap().tool, "list_tasks");
        assert_eq!(s.list.as_ref().unwrap().args["projectId"], "{id}", "an id the user replaces with the project's");
        assert_eq!(s.get.unwrap().tool, "get_task");
        let status = s.status.unwrap();
        assert_eq!((status.tool.as_str(), &status.args["status"]), ("update_task_status", &json!("{status}")));
        let comment = s.comment.unwrap();
        assert_eq!((comment.tool.as_str(), &comment.args["content"]), ("create_task_comment", &json!("{comment}")));
    }

    #[test]
    fn kaneo_lists_open_items_reads_one_and_moves_it() {
        let home = temp_home("kaneo");
        let log = home.join("calls.log");
        with_fake_server(&home, &log);
        let source = Source::kaneo("work", "kaneo", "p-1");
        upsert(&home, source.clone()).unwrap();
        let open = items(&home, &source, &home).unwrap();
        let titles: Vec<&str> = open.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Fix login", "Write docs"], "done items are left out");
        assert_eq!((open[0].assignee.as_str(), open[0].labels.clone()), ("victor", vec!["bug".to_string()]));
        assert!(open[0].matches("to-do", "VIC", "bug") && !open[0].matches("", "ana", ""));
        let one = item(&home, &source, "t2", &home).unwrap();
        assert_eq!(one.title, "Write docs");
        let said = begin(&home, &source, &open[0], &home.to_string_lossy(), "claude-a", Some("t-9"), "bca/t1-fix-login/claude-a").unwrap();
        assert_eq!(said, "work t1: moved it to in-progress, commented.");
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains(r#""projectId":"p-1""#), "{calls}");
        assert!(calls.contains(r#""status":"in-progress""#) && calls.contains(r#""taskId":"t1""#), "{calls}");
        assert!(calls.contains("branch bca/t1-fix-login/claude-a"), "{calls}");
        let pending = pending_prompts(&home);
        assert_eq!(pending.len(), 1);
        assert!(pending[0].1.contains("# Fix login") && pending[0].1.contains("Users cannot log in."));
        let report = merged(&home, "other", Some("t-9"), "Merged x into main");
        assert_eq!(report, "work t1: moved it to done, commented.");
        assert!(started(&home)[0].done);
        assert_eq!(merged(&home, "claude-a", None, "again"), "", "a done item moves once");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_kaneo_source_server_reaches_that_projects_agents() {
        let home = temp_home("inject");
        with_fake_server(&home, &home.join("log"));
        let project = home.join("app");
        std::fs::create_dir_all(&project).unwrap();
        let mut source = Source::kaneo("work", "kaneo", "p-1");
        source.projects = vec![project.to_string_lossy().into_owned()];
        upsert(&home, source).unwrap();
        let lookup = |_: &str| None;
        let names = |dir: &Path| crate::mcp::for_dir_in(&home, &dir.to_string_lossy(), None, &lookup).0.into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names(&project), ["kaneo"]);
        assert!(names(&home).is_empty(), "another project does not get it");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn github_goes_through_gh_with_its_own_sign_in() {
        let home = temp_home("github");
        let log = home.join("gh.log");
        let gh = home.join("gh");
        let issues = r#"[{"number":12,"title":"Crash on start","state":"OPEN","assignees":[{"login":"vb"}],"labels":[{"name":"bug"}],"url":"https://github.com/o/r/issues/12","body":"Stack trace"}]"#;
        std::fs::write(&gh, format!("#!/bin/sh\necho \"$@\" >> '{}'\ncase \"$2\" in list) echo '{issues}';; view) echo '{}';; esac\n", log.display(), &issues[1..issues.len() - 1])).unwrap();
        std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let source = Source { started_status: Some("in progress".into()), ..Source::github("gh", Some("o/r")) };
        let list = items_with_gh(&gh, || items(&home, &source, &home)).unwrap();
        assert_eq!(list[0], Item {
            id: "12".into(),
            title: "Crash on start".into(),
            status: "OPEN".into(),
            assignee: "vb".into(),
            link: "https://github.com/o/r/issues/12".into(),
            body: "Stack trace".into(),
            labels: vec!["bug".into()],
        });
        let one = items_with_gh(&gh, || item(&home, &source, "12", &home)).unwrap();
        assert_eq!(one.title, "Crash on start");
        let done = items_with_gh(&gh, || moved(&home, &source, "12", Moment::Merged, "Merged", &home)).unwrap();
        assert_eq!(done, ["commented", "closed it"]);
        let started = items_with_gh(&gh, || moved(&home, &source, "12", Moment::Started, "On bca/x", &home)).unwrap();
        assert_eq!(started, ["commented", "labelled it in progress"]);
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains("issue list --state open --limit 100 --json number,title,state,assignees,labels,url,body --repo o/r"), "{calls}");
        assert!(calls.contains("issue close 12 --repo o/r") && calls.contains("issue edit 12 --add-label in progress --repo o/r"), "{calls}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Runs `f` with `BCA_GH` pointing at a fake `gh`. Tests that set it hold this lock.
    fn items_with_gh<T>(gh: &Path, f: impl FnOnce() -> T) -> T {
        static GH: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = GH.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: only these tests read BCA_GH, under the lock.
        unsafe { std::env::set_var("BCA_GH", gh) };
        let out = f();
        unsafe { std::env::remove_var("BCA_GH") };
        out
    }

    #[test]
    fn a_source_needs_a_known_server_and_a_list_tool() {
        let home = temp_home("checks");
        assert!(upsert(&home, Source::kaneo("k", "nope", "p")).unwrap_err().contains("No MCP server named nope"));
        crate::mcp::upsert(&home, Managed { name: "s".into(), transport: Transport::Http { url: "http://127.0.0.1:9/mcp".into(), headers: Default::default() }, all_projects: false, projects: vec![], off_in: vec![], summary: String::new(), source: None }).unwrap();
        assert!(upsert(&home, Source { server: Some("s".into()), ..Source::bare("g", Kind::Mcp) }).is_err());
        upsert(&home, Source::github("gh", None)).unwrap();
        assert_eq!(load(&home).unwrap().sources.len(), 1);
        remove(&home, "gh").unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_first_message_and_names_come_from_the_item() {
        let item = Item { id: "#12".into(), title: "Crash on start".into(), body: "Trace".into(), link: "https://x/12".into(), ..Item::default() };
        let text = prompt(&Source::github("gh", None), &item);
        assert!(text.starts_with("Work on this item from gh (GitHub #12), https://x/12:\n\n# Crash on start\n\nTrace\n"), "{text}");
        assert_eq!(task_name(&item), "12 Crash on start");
    }
}
