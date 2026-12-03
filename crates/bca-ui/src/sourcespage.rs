//! Task Sources: where work items come from (`bca::tasksource`), and a Tasks panel per project that lists the open
//! items of its sources and starts one as a task. Adding a source: Kaneo or GitHub (presets, no mapping), or any of
//! BC Agents' MCP servers, whose tools are listed and a mapping suggested for the user to confirm. Listing items,
//! starting one and loading tools run off the UI thread.

use crate::page::{self, Look, PageEvent};
use bca::mcp::{self, Managed, Transport};
use bca::mcp_client::Tool;
use bca::tasksource::{self, Call, Fields, Item, Kind, Source};
use bca_app_core::AppCore;
use gpui::{AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Arc;

/// The Add form's text fields, in order.
const FIELDS: [(&str, &str); 14] = [
    ("Name", "Name, such as work"),
    ("Kaneo MCP URL", "https://kaneo.example.com/mcp (or leave empty and pick a server)"),
    ("Kaneo header", "Authorization: Bearer ${KANEO_TOKEN} (optional)"),
    ("Kaneo project", "Kaneo project id whose tasks to list"),
    ("GitHub repo", "owner/name; empty: the project's own repository"),
    ("List tool", "Tool that lists items"),
    ("List arguments", "JSON, such as {\"projectId\": \"p1\"}"),
    ("Get tool", "Tool that reads one item (optional)"),
    ("Status tool", "Tool that changes an item's status (optional)"),
    ("Comment tool", "Tool that comments on an item (optional)"),
    ("Result fields", "id=id, title=title, status=status, assignee=assignee, link=url, body=description, labels=labels"),
    ("Started status", "Status when the work starts; empty: unchanged (GitHub: a label)"),
    ("Done status", "Status when its branch is merged; empty: unchanged"),
    ("Filter", "status, @assignee or #label"),
];
const NAME: usize = 0;
const KANEO_URL: usize = 1;
const KANEO_HEADER: usize = 2;
const KANEO_PROJECT: usize = 3;
const REPO: usize = 4;
const LIST: usize = 5;
const LIST_ARGS: usize = 6;
const GET: usize = 7;
const STATUS: usize = 8;
const COMMENT: usize = 9;
const RESULT_FIELDS: usize = 10;
const STARTED: usize = 11;
const DONE: usize = 12;
const FILTER: usize = 13;

/// What the Tasks panel shows for one source.
enum Listing {
    Loading,
    Items(Vec<Item>),
    Failed(String),
}

pub struct SourcesPage {
    core: Arc<AppCore>,
    projects: Vec<String>,
    project: Option<usize>,
    agents: Vec<(String, String)>,
    agent: usize,
    sources: Vec<Source>,
    servers: Vec<Managed>,
    listings: Vec<(String, Listing)>,
    inputs: Vec<Entity<InputState>>,
    kind: Kind,
    /// Generic MCP: the chosen server, and its tools once loaded.
    server: Option<String>,
    tools: Option<Result<Vec<Tool>, String>>,
    comments: bool,
    /// The new source is for the chosen project only.
    this_project: bool,
    fill: Vec<(usize, String)>,
    /// An item being started, by source and id.
    starting: Option<(String, String)>,
    note: Option<SharedString>,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for SourcesPage {}

impl SourcesPage {
    pub fn new(core: Arc<AppCore>, projects: Vec<String>, agents: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inputs = FIELDS.iter().map(|(_, hint)| cx.new(|cx| InputState::new(window, cx).placeholder(*hint))).collect();
        // Only Claude Code and Codex take an item's text as their first message.
        let agents: Vec<(String, String)> = agents.into_iter().filter(|(k, _)| k == "claude" || k == "codex").collect();
        let mut page = SourcesPage {
            core,
            project: (!projects.is_empty()).then_some(0),
            projects,
            agents,
            agent: 0,
            sources: Vec::new(),
            servers: Vec::new(),
            listings: Vec::new(),
            inputs,
            kind: Kind::Kaneo,
            server: None,
            tools: None,
            comments: true,
            this_project: true,
            fill: Vec::new(),
            starting: None,
            note: None,
            error: None,
        };
        page.reload(true, cx);
        page
    }

    fn text(&self, field: usize, cx: &Context<Self>) -> String {
        self.inputs[field].read(cx).value().trim().to_string()
    }

    fn project_path(&self) -> Option<String> {
        self.project.and_then(|i| self.projects.get(i)).cloned()
    }

    /// Reads the sources and servers again (and with `refresh`, lists the items) off the UI thread.
    fn reload(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let home = self.core.cfg.home.clone();
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { (tasksource::load(&home), mcp::load(&home)) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match read.0 {
                    Ok(file) => p.sources = file.sources,
                    Err(e) => p.error = Some(e.into()),
                }
                p.servers = read.1.map(|f| f.servers).unwrap_or_default();
                if refresh {
                    p.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Lists the open items of every source of the chosen project, each source off the UI thread on its own.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project_path() else { return };
        let root = std::path::PathBuf::from(&project);
        let mine: Vec<Source> = self.sources.iter().filter(|s| s.applies_to(&root, &root)).cloned().collect();
        self.listings = mine.iter().map(|s| (s.name.clone(), Listing::Loading)).collect();
        for source in mine {
            let (core, project) = (self.core.clone(), project.clone());
            cx.spawn(async move |this, cx| {
                let name = source.name.clone();
                let result = cx.background_executor().spawn(async move { core.source_items(&source, &project) }).await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |p, cx| {
                    if let Some(slot) = p.listings.iter_mut().find(|(n, _)| *n == name) {
                        slot.1 = match result {
                            Ok(items) => Listing::Items(items),
                            Err(e) => Listing::Failed(e),
                        };
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn start(&mut self, source: String, id: String, cx: &mut Context<Self>) {
        let (Some(project), Some((kind, _))) = (self.project_path(), self.agents.get(self.agent).cloned()) else {
            self.error = Some("Install Claude Code or Codex to start an item.".into());
            cx.notify();
            return;
        };
        let Some(found) = self.sources.iter().find(|s| s.name == source).cloned() else { return };
        self.starting = Some((source, id.clone()));
        self.error = None;
        self.note = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let started = cx.background_executor().spawn(async move { core.source_start(&found, &id, &project, &kind) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.starting = None;
                match started {
                    Ok(started) => {
                        p.note = (!started.item_note.is_empty()).then(|| started.item_note.into());
                        if let Some(agent) = started.changed.agent {
                            cx.emit(PageEvent::OpenAgent(agent));
                        }
                        p.refresh(cx);
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Generic MCP: lists the chosen server's tools and fills in the suggested mapping.
    fn load_tools(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone().and_then(|n| self.servers.iter().find(|s| s.name == n).cloned()) else {
            self.error = Some("Pick one of BC Agents' MCP servers first (add it on the MCP Servers page).".into());
            cx.notify();
            return;
        };
        self.tools = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { server.transport.expanded().and_then(|t| bca::mcp_client::test(&t)) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match result {
                    Ok(report) => {
                        let s = Source::suggest("", &server.name, &report.tools);
                        let tool = |c: &Option<Call>| c.as_ref().map(|c| c.tool.clone()).unwrap_or_default();
                        let args = s.list.as_ref().map(|c| Value::Object(c.args.clone()).to_string()).unwrap_or_default();
                        p.fill = vec![(LIST, tool(&s.list)), (LIST_ARGS, args), (GET, tool(&s.get)), (STATUS, tool(&s.status)), (COMMENT, tool(&s.comment))];
                        p.tools = Some(Ok(report.tools));
                    }
                    Err(e) => p.tools = Some(Err(e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The source the Add form describes, and an MCP server to add with it (Kaneo by address).
    fn form_source(&self, cx: &Context<Self>) -> Result<(Source, Option<Managed>), String> {
        let name = self.text(NAME, cx);
        if name.is_empty() {
            return Err("Give the source a name".into());
        }
        let status = |field: usize| Some(self.text(field, cx)).filter(|s| !s.is_empty());
        let (mut source, add) = match self.kind {
            Kind::Github => (Source::github(&name, Some(&self.text(REPO, cx))), None),
            Kind::Kaneo => {
                let project_id = self.text(KANEO_PROJECT, cx);
                if project_id.is_empty() {
                    return Err("Give the Kaneo project id whose tasks to list".into());
                }
                let url = self.text(KANEO_URL, cx);
                if url.is_empty() {
                    let server = self.server.clone().ok_or("Give the Kaneo MCP server's address, or pick one of BC Agents' servers")?;
                    (Source::kaneo(&name, &server, &project_id), None)
                } else {
                    let header = self.text(KANEO_HEADER, cx);
                    let headers = match header.split_once(':') {
                        Some((k, v)) => [(k.trim().to_string(), v.trim().to_string())].into_iter().collect(),
                        None if header.is_empty() => Default::default(),
                        None => return Err("The header is Name: value".into()),
                    };
                    let managed = Managed { name: name.clone(), transport: Transport::Http { url, headers }, all_projects: false, projects: vec![], off_in: vec![], summary: String::new(), source: None };
                    mcp::check(&managed)?;
                    (Source::kaneo(&name, &name, &project_id), Some(managed))
                }
            }
            Kind::Mcp => {
                let server = self.server.clone().ok_or("Pick the MCP server it reads")?;
                let call = |field: usize, args: Map<String, Value>| Some(self.text(field, cx)).filter(|t| !t.is_empty()).map(|tool| Call { tool, args });
                let list_args = match self.text(LIST_ARGS, cx) {
                    a if a.is_empty() => Map::new(),
                    a => serde_json::from_str::<Map<String, Value>>(&a).map_err(|e| format!("List arguments are not a JSON object: {e}"))?,
                };
                let mut source = Source::suggest(&name, &server, &[]);
                source.list = call(LIST, list_args);
                // The other tools' arguments as suggested from their schemas, for the tools now chosen.
                let args = |field: usize, fallback: &[&str]| {
                    let tool = self.text(field, cx);
                    match self.tools.as_ref().and_then(|t| t.as_ref().ok()).and_then(|tools| tools.iter().find(|t| t.name == tool)) {
                        Some(found) => tasksource::suggested_args(&found.input_schema),
                        None => placeholder_args(fallback),
                    }
                };
                source.get = call(GET, args(GET, &["{id}"]));
                source.status = call(STATUS, args(STATUS, &["{id}", "{status}"]));
                source.comment = call(COMMENT, args(COMMENT, &["{id}", "{comment}"]));
                source.fields = parse_fields(&self.text(RESULT_FIELDS, cx))?;
                (source, None)
            }
        };
        if let Some(started) = status(STARTED) {
            source.started_status = Some(started);
        }
        if let Some(done) = status(DONE) {
            source.done_status = Some(done);
        }
        source.comment_on_start = self.comments;
        source.comment_on_done = self.comments;
        if self.this_project && let Some(project) = self.project_path() {
            source.projects = vec![project];
        }
        Ok((source, add))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (source, add) = match self.form_source(cx) {
            Ok(made) => made,
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
                return;
            }
        };
        let home = self.core.cfg.home.clone();
        self.error = None;
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move {
                    if let Some(server) = add {
                        mcp::upsert(&home, server)?;
                    }
                    tasksource::upsert(&home, source)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match saved {
                    Ok(()) => p.fill = (0..FILTER).map(|i| (i, String::new())).collect(),
                    Err(e) => p.error = Some(e.into()),
                }
                p.reload(true, cx);
            });
        })
        .detach();
    }

    fn remove(&mut self, name: String, cx: &mut Context<Self>) {
        let home = self.core.cfg.home.clone();
        cx.spawn(async move |this, cx| {
            let removed = cx.background_executor().spawn(async move { tasksource::remove(&home, &name) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                if let Err(e) = removed {
                    p.error = Some(e.into());
                }
                p.reload(true, cx);
            });
        })
        .detach();
    }

    fn tasks_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let filter = self.text(FILTER, cx);
        let (mut status, mut assignee, mut label) = (String::new(), String::new(), String::new());
        for word in filter.split_whitespace() {
            match (word.strip_prefix('@'), word.strip_prefix('#')) {
                (Some(a), _) => assignee = a.to_string(),
                (_, Some(l)) => label = l.to_string(),
                _ => status = word.to_string(),
            }
        }
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(8.))
                .child(div().flex_1().child(Input::new(&self.inputs[FILTER])))
                .children(self.agents.iter().enumerate().map(|(i, (_, label))| {
                    page::chip(SharedString::from(format!("src-agent-{i}")), label.clone(), self.agent == i, cx, cx.listener(move |p, _, _, cx| {
                        p.agent = i;
                        cx.notify();
                    }))
                }))
                .child(page::button("src-refresh", "Refresh", Look::Plain, true, cx, cx.listener(|p, _, _, cx| p.refresh(cx)))),
        );
        if self.listings.is_empty() {
            card = card.child(page::note("This project has no task sources. Add one below.", cx));
        }
        for (name, listing) in &self.listings {
            card = card.child(div().pt(px(4.)).font_weight(gpui::FontWeight::SEMIBOLD).child(name.clone()));
            match listing {
                Listing::Loading => card = card.child(page::note("Loading…", cx)),
                Listing::Failed(e) => card = card.child(page::error(e.clone())),
                Listing::Items(items) => {
                    let shown: Vec<&Item> = items.iter().filter(|i| i.matches(&status, &assignee, &label)).collect();
                    if shown.is_empty() {
                        card = card.child(page::note("No open items.", cx));
                    }
                    for item in shown {
                        let busy = self.starting.as_ref().is_some_and(|(s, i)| s == name && *i == item.id);
                        let meta: Vec<String> = [item.status.clone(), (!item.assignee.is_empty()).then(|| format!("@{}", item.assignee)).unwrap_or_default(), item.labels.iter().map(|l| format!("#{l}")).collect::<Vec<_>>().join(" ")]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect();
                        let (source, id) = (name.clone(), item.id.clone());
                        card = card.child(
                            h_flex()
                                .gap(px(8.))
                                .py(px(3.))
                                .border_b_1()
                                .border_color(theme.border)
                                .child(div().w(px(56.)).flex_none().text_color(theme.muted_foreground).child(item.id.clone()))
                                .child(v_flex().flex_1().min_w_0().child(item.title.clone()).child(page::note(meta.join("  "), cx)))
                                .child(page::button(
                                    SharedString::from(format!("src-start-{name}-{}", item.id)),
                                    if busy { "Starting…" } else { "Start" },
                                    Look::Primary,
                                    self.starting.is_none() && !self.agents.is_empty(),
                                    cx,
                                    cx.listener(move |p, _, _, cx| p.start(source.clone(), id.clone(), cx)),
                                )),
                        );
                    }
                }
            }
        }
        card.child(page::note(
            "Start makes a task with its own worktree and branch named after the item; its conversation gets the item's title and body as its first message. The item moves to its started status, and to done when the branch is merged from the conversation's menu.",
            cx,
        ))
        .into_any_element()
    }

    fn sources_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut card = page::card(cx);
        if self.sources.is_empty() {
            card = card.child(page::note("No task sources yet.", cx));
        }
        for s in &self.sources {
            let via = match s.kind {
                Kind::Github => format!("gh, {}", s.repo.as_deref().unwrap_or("the project's repository")),
                _ => format!("MCP server {}", s.server.as_deref().unwrap_or("?")),
            };
            let scope = if s.projects.is_empty() { "every project".to_string() } else { s.projects.iter().map(|p| short(p)).collect::<Vec<_>>().join(", ") };
            let moves = format!(
                "Started: {}. Merged: {}.",
                s.started_status.as_deref().unwrap_or("unchanged"),
                s.done_status.as_deref().unwrap_or("unchanged")
            );
            let name = s.name.clone();
            card = card.child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format!("{} ({})", s.name, s.kind.label())))
                            .child(page::note(format!("{via}; {scope}"), cx))
                            .child(page::note(moves, cx)),
                    )
                    .child(page::button(SharedString::from(format!("src-remove-{name}")), "Remove", Look::Danger, true, cx, cx.listener(move |p, _, _, cx| p.remove(name.clone(), cx)))),
            );
        }
        card.into_any_element()
    }

    fn add_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let field = |i: usize, cx: &mut Context<Self>| page::field(FIELDS[i].0, Input::new(&self.inputs[i]), cx);
        let mut kinds = h_flex().gap(px(6.));
        for kind in [Kind::Kaneo, Kind::Github, Kind::Mcp] {
            kinds = kinds.child(page::chip(SharedString::from(format!("src-kind-{}", kind.label())), kind.label(), self.kind == kind, cx, cx.listener(move |p, _, _, cx| {
                p.kind = kind;
                cx.notify();
            })));
        }
        let mut card = page::card(cx).child(kinds).child(field(NAME, cx));
        let server_chips = |cx: &mut Context<Self>| {
            let mut chips = h_flex().gap(px(6.)).flex_wrap().pl(px(130.));
            for s in &self.servers {
                let name = s.name.clone();
                let on = self.server.as_deref() == Some(&name);
                chips = chips.child(page::chip(SharedString::from(format!("src-server-{name}")), name.clone(), on, cx, cx.listener(move |p, _, _, cx| {
                    p.server = if on { None } else { Some(name.clone()) };
                    p.tools = None;
                    cx.notify();
                })));
            }
            chips
        };
        card = match self.kind {
            Kind::Kaneo => card
                .child(field(KANEO_URL, cx))
                .child(field(KANEO_HEADER, cx))
                .child(server_chips(cx))
                .child(field(KANEO_PROJECT, cx))
                .child(page::note("Lists the project's tasks with list_tasks, reads one with get_task, moves it with update_task_status (in-progress, then done) and comments with create_task_comment.", cx)),
            Kind::Github => card
                .child(field(REPO, cx))
                .child(page::note("Issues through the GitHub CLI (gh) and its own sign-in: open issues are listed, a merge closes the issue. GitHub has no In progress; give a label as the started status to add one.", cx)),
            Kind::Mcp => {
                let tools = match &self.tools {
                    Some(Ok(found)) => page::note(format!("Its tools: {}", found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")), cx),
                    Some(Err(e)) => page::error(e.clone()),
                    None => page::note("Pick a server, then Load Tools: BC Agents suggests which tool does what.", cx),
                };
                card.child(server_chips(cx))
                    .child(h_flex().pl(px(130.)).gap(px(8.)).child(page::button("src-load-tools", "Load Tools", Look::Plain, self.server.is_some(), cx, cx.listener(|p, _, _, cx| p.load_tools(cx)))).child(tools))
                    .child(field(LIST, cx))
                    .child(field(LIST_ARGS, cx))
                    .child(field(GET, cx))
                    .child(field(STATUS, cx))
                    .child(field(COMMENT, cx))
                    .child(field(RESULT_FIELDS, cx))
                    .child(page::note("Arguments may say {id}, {status} and {comment}. A field path reaches into objects and across lists: assignee.name, labels.name.", cx))
            }
        };
        let comments = self.comments;
        let here = self.this_project;
        let scope = self.project_path().map_or("This project".to_string(), |p| format!("Only {}", short(&p)));
        card.child(field(STARTED, cx))
            .child(field(DONE, cx))
            .child(
                h_flex()
                    .pl(px(130.))
                    .gap(px(8.))
                    .child(page::chip("src-comments", "Comment with the branch", comments, cx, cx.listener(move |p, _, _, cx| {
                        p.comments = !comments;
                        cx.notify();
                    })))
                    .child(page::chip("src-here", scope, here, cx, cx.listener(move |p, _, _, cx| {
                        p.this_project = !here;
                        cx.notify();
                    })))
                    .child(div().flex_1())
                    .child(page::button("src-save", "Add Source", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.save(cx)))),
            )
            .child(page::note("Credentials stay with the MCP server's settings or with gh; BC Agents keeps the address and the mapping. The source's MCP server is given to the project's agents, so a worker can read its item.", cx))
            .into_any_element()
    }
}

/// Arguments that pass each placeholder under the name the suggestion would give it.
fn placeholder_args(which: &[&str]) -> Map<String, Value> {
    which
        .iter()
        .map(|p| {
            let key = match *p {
                "{id}" => "id",
                "{status}" => "status",
                _ => "comment",
            };
            (key.to_string(), Value::String(p.to_string()))
        })
        .collect()
}

/// `id=number, title=title, …` into result fields; a field not named keeps its default path.
fn parse_fields(text: &str) -> Result<Fields, String> {
    let mut fields = Fields::default();
    for pair in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (field, path) = pair.split_once('=').ok_or_else(|| format!("{pair:?} is not field=path"))?;
        let path = path.trim().to_string();
        match field.trim() {
            "id" => fields.id = path,
            "title" => fields.title = path,
            "status" => fields.status = path,
            "assignee" => fields.assignee = path,
            "link" => fields.link = path,
            "body" => fields.body = path,
            "labels" => fields.labels = path,
            other => return Err(format!("{other} is not id, title, status, assignee, link, body or labels")),
        }
    }
    Ok(fields)
}

fn short(path: &str) -> String {
    Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

impl Render for SourcesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for (field, text) in std::mem::take(&mut self.fill) {
            self.inputs[field].update(cx, |st, cx| st.set_value(text, window, cx));
        }
        let mut body = page::frame("sources", "Task Sources", Some("Work items from Kaneo, GitHub or any MCP server, started as tasks.".into()), cx);
        if let Some(e) = self.error.clone() {
            body = body.child(page::error(e));
        }
        if let Some(n) = self.note.clone() {
            body = body.child(page::note(n, cx));
        }
        if !self.projects.is_empty() {
            let mut chips = h_flex().gap(px(6.)).flex_wrap();
            for (i, path) in self.projects.iter().enumerate() {
                chips = chips.child(page::chip(SharedString::from(format!("src-project-{i}")), short(path), self.project == Some(i), cx, cx.listener(move |p, _, _, cx| {
                    p.project = Some(i);
                    p.refresh(cx);
                })));
            }
            body = body.child(page::section("Project", cx)).child(chips);
        }
        body.child(page::section("Tasks", cx))
            .child(self.tasks_panel(cx))
            .child(page::section("Sources", cx))
            .child(self.sources_card(cx))
            .child(page::section("Add a Source", cx))
            .child(self.add_card(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_fields_are_read_from_one_line() {
        let f = parse_fields("id=number, assignee=assignees.login").unwrap();
        assert_eq!((f.id.as_str(), f.assignee.as_str(), f.title.as_str()), ("number", "assignees.login", "title"));
        assert!(parse_fields("colour=x").is_err());
        assert_eq!(placeholder_args(&["{id}", "{status}"])["status"], "{status}");
    }
}
