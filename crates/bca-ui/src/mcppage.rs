//! MCP Servers: the servers BC Agents gives its agents (`bca::mcp`), turned on per project or for every project,
//! each with a Test that starts it and lists its tools; and, read-only, the servers Claude Code and Codex have
//! configured themselves. Reading files of other programs, starting a server and saving all run off the UI thread.
//! "Add from a Repository" takes a GitHub or GitLab address and works the server out (`bca::mcp_import`): from the
//! repository's files, else with the user's agent CLI; what it found is shown to confirm before it is saved.

use crate::page::{self, Look, PageEvent};
use bca::mcp::{self, Configured, Managed, Transport};
use bca::mcp_import::{self, Detected};
use bca::mcp_client::Report;
use bca_app_core::AppCore;
use gpui::{AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct McpPage {
    core: Arc<AppCore>,
    /// The sidebar's projects; the chosen one is what per-project switches and the agents' list are about.
    projects: Vec<String>,
    project: Option<usize>,
    servers: Vec<Managed>,
    configured: Vec<Configured>,
    /// Test results by server name: what it offered, or why it did not start. Present while one runs: `None`.
    tests: HashMap<String, Option<Result<Report, String>>>,
    name: Entity<InputState>,
    target: Entity<InputState>,
    args: Entity<InputState>,
    pairs: Entity<InputState>,
    all_projects: bool,
    /// Text for the form's fields, put in at the next render (setting an input needs the window).
    fill: Option<[String; 4]>,
    error: Option<SharedString>,
    /// The repository address for "Add from a Repository".
    repo_url: Entity<InputState>,
    import: Import,
    /// One input per value the found server needs, made at the next render (inputs need the window).
    need_inputs: Vec<(String, Entity<InputState>)>,
    /// Empty the address field at the next render (after a server was added).
    fill_url: bool,
}

/// Where "Add from a Repository" is.
enum Import {
    Idle,
    Looking,
    Found(Box<Detected>),
    Failed(SharedString),
}

impl EventEmitter<PageEvent> for McpPage {}

impl McpPage {
    pub fn new(core: Arc<AppCore>, projects: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut page = McpPage {
            project: (!projects.is_empty()).then_some(0),
            projects,
            core,
            servers: Vec::new(),
            configured: Vec::new(),
            tests: HashMap::new(),
            name: input("Name, such as kaneo", window, cx),
            target: input("Command (npx, uvx, a path) or https:// address", window, cx),
            args: input("Arguments, separated by spaces", window, cx),
            pairs: input("Env (KEY=value) or headers (Name: value), separated by ;  Values may say ${VAR}", window, cx),
            all_projects: false,
            fill: None,
            error: None,
            repo_url: input("https://github.com/owner/repo or https://gitlab.com/group/repo", window, cx),
            import: Import::Idle,
            need_inputs: Vec::new(),
            fill_url: false,
        };
        page.reload(cx);
        page
    }

    fn project_path(&self) -> Option<String> {
        self.project.and_then(|i| self.projects.get(i)).cloned()
    }

    /// Reads BC Agents' servers and the agents' own configuration again, off the UI thread.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let home = self.core.cfg.home.clone();
        let project = self.project_path();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    let root = project.map(|p| bca::hindsight::project_root(Path::new(&p)));
                    (mcp::load(&home), mcp::configured(root.as_deref()))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                match read.0 {
                    Ok(file) => p.servers = file.servers,
                    Err(e) => p.error = Some(e.into()),
                }
                p.configured = read.1;
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves a change to the servers off the UI thread, then reads them again.
    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&Path) -> Result<(), String> + Send + 'static) {
        let home = self.core.cfg.home.clone();
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { change(&home) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                if let Err(e) = result {
                    p.error = Some(e.into());
                }
                p.reload(cx);
            });
        })
        .detach();
    }

    /// The chosen project as BC Agents keeps it: its repository's main checkout.
    fn toggle_here(&mut self, name: String, on: bool, cx: &mut Context<Self>) {
        let Some(project) = self.project_path() else { return };
        self.change(cx, move |home| {
            let root = bca::hindsight::project_root(Path::new(&project)).to_string_lossy().into_owned();
            mcp::update(home, &name, |m| m.set_enabled(&root, on))
        });
    }

    fn toggle_all(&mut self, name: String, on: bool, cx: &mut Context<Self>) {
        self.change(cx, move |home| mcp::update(home, &name, |m| m.set_all(on)));
    }

    fn remove(&mut self, name: String, cx: &mut Context<Self>) {
        self.tests.remove(&name);
        self.change(cx, move |home| mcp::remove(home, &name));
    }

    /// Starts the server, lists its tools and stops it, off the UI thread.
    fn test(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(server) = self.servers.iter().find(|s| s.name == name).cloned() else { return };
        self.tests.insert(name.clone(), None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { server.transport.expanded().and_then(|t| bca::mcp_client::test(&t)) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.tests.insert(name, Some(result));
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts a server into the form, to change it and save it again under its name.
    fn edit(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(server) = self.servers.iter().find(|s| s.name == name) else { return };
        let (target, args, pairs) = match &server.transport {
            Transport::Stdio { command, args, env } => {
                (command.clone(), args.join(" "), env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; "))
            }
            Transport::Http { url, headers } => (url.clone(), String::new(), headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; ")),
        };
        self.all_projects = server.all_projects;
        self.fill = Some([server.name.clone(), target, args, pairs]);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>, cx: &Context<Self>| input.read(cx).value().trim().to_string();
        let (name, target, args, pairs) = (text(&self.name, cx), text(&self.target, cx), text(&self.args, cx), text(&self.pairs, cx));
        let server = match form_server(&name, &target, &args, &pairs) {
            Ok(transport) => transport,
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
                return;
            }
        };
        let existing = self.servers.iter().find(|s| s.name == name).cloned();
        let all = self.all_projects;
        let project = self.project_path();
        self.fill = Some(Default::default());
        self.change(cx, move |home| {
            // A server saved again keeps where it is on; a new one is on for the chosen project (or every one).
            let mut managed = existing.unwrap_or_else(|| Managed { name: name.clone(), transport: server.clone(), all_projects: false, projects: vec![], off_in: vec![], summary: String::new(), source: None });
            managed.transport = server;
            if all != managed.all_projects {
                managed.set_all(all);
            }
            if !all && managed.projects.is_empty() && let Some(project) = project {
                managed.projects.push(bca::hindsight::project_root(Path::new(&project)).to_string_lossy().into_owned());
            }
            mcp::upsert(home, managed)
        });
    }

    /// Reads the repository and works its server out, off the UI thread (a few seconds; longer when the agent reads).
    fn find_server(&mut self, cx: &mut Context<Self>) {
        let url = self.repo_url.read(cx).value().trim().to_string();
        if url.is_empty() || matches!(self.import, Import::Looking) {
            return;
        }
        self.import = Import::Looking;
        self.need_inputs.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { mcp_import::detect_any(&url) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.import = match result {
                    Ok(d) => Import::Found(Box::new(d)),
                    Err(e) => Import::Failed(e.into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the found server with the values typed in, on for the chosen project or every one.
    fn add_found(&mut self, cx: &mut Context<Self>) {
        let Import::Found(detected) = &self.import else { return };
        let detected = (**detected).clone();
        let values: BTreeMap<String, String> = self.need_inputs.iter().map(|(k, input)| (k.clone(), input.read(cx).value().trim().to_string())).collect();
        let all = self.all_projects;
        let project = self.project_path();
        self.import = Import::Idle;
        self.need_inputs.clear();
        self.fill_url = true;
        self.change(cx, move |home| {
            let mut managed = mcp_import::managed(&detected, &values, all);
            if !all && let Some(project) = project {
                managed.projects.push(bca::hindsight::project_root(Path::new(&project)).to_string_lossy().into_owned());
            }
            mcp::upsert(home, managed)
        });
    }

    /// Puts the found server into the form below, to change it before saving.
    fn edit_found(&mut self, cx: &mut Context<Self>) {
        let Import::Found(detected) = &self.import else { return };
        let (target, args, pairs) = match &detected.transport {
            Transport::Stdio { command, args, env } => (command.clone(), args.join(" "), env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")),
            Transport::Http { url, headers } => (url.clone(), String::new(), headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; ")),
        };
        self.fill = Some([detected.name.clone(), target, args, pairs]);
        self.import = Import::Idle;
        self.need_inputs.clear();
        cx.notify();
    }

    fn import_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let all = self.all_projects;
        let looking = matches!(self.import, Import::Looking);
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(8.))
                .child(div().flex_1().child(Input::new(&self.repo_url)))
                .child(page::button("mcp-find", if looking { "Looking…" } else { "Find Server" }, Look::Primary, !looking, cx, cx.listener(|p, _, _, cx| p.find_server(cx)))),
        );
        match &self.import {
            Import::Idle => {
                card = card.child(page::note(
                    "Paste a repository's address. BC Agents reads its server.json, README, package.json or pyproject.toml; when they do not say how to run it, your agent CLI reads them. Nothing is run or saved until you add it.",
                    cx,
                ));
            }
            Import::Looking => card = card.child(page::note("Reading the repository…", cx)),
            Import::Failed(e) => card = card.child(page::error(e.clone())),
            Import::Found(d) => {
                let how = match d.confidence {
                    mcp_import::Confidence::High => "the repository says how to run it",
                    mcp_import::Confidence::Medium => "worked out from the repository; check the command",
                    mcp_import::Confidence::Low => "a guess; check it before adding",
                };
                card = card
                    .child(page::field("Name", div().font_weight(gpui::FontWeight::SEMIBOLD).child(d.name.clone()), cx))
                    .child(page::field("Runs", div().text_size(px(12.)).child(d.transport.summary()), cx))
                    .when(!d.summary.is_empty(), |c| c.child(page::field("What it does", div().text_size(px(12.)).child(d.summary.clone()), cx)))
                    .child(page::field("Found in", page::note(format!("{} ({how})", d.source), cx), cx));
                for (name, input) in &self.need_inputs {
                    let need = d.needs.iter().find(|n| &n.name == name);
                    let label = format!("{name}{}", if need.is_some_and(|n| n.required) { " *" } else { "" });
                    card = card.child(page::field(label, Input::new(input), cx));
                }
                if !d.needs.is_empty() {
                    card = card.child(page::note("Leave a value empty to read it from your environment (${NAME}) when an agent starts.", cx));
                }
                let scope = match self.project_path() {
                    Some(p) => format!("On for {}", short(&p)),
                    None => "On for no project yet".to_string(),
                };
                card = card.child(
                    h_flex()
                        .pl(px(130.))
                        .gap(px(8.))
                        .child(page::chip("mcp-import-here", scope, !all, cx, cx.listener(|p, _, _, cx| { p.all_projects = false; cx.notify(); })))
                        .child(page::chip("mcp-import-all", "Every Project", all, cx, cx.listener(|p, _, _, cx| { p.all_projects = true; cx.notify(); })))
                        .child(div().flex_1())
                        .child(page::button("mcp-import-edit", "Edit First", Look::Plain, true, cx, cx.listener(|p, _, _, cx| p.edit_found(cx))))
                        .child(page::button("mcp-import-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|p, _, _, cx| {
                            p.import = Import::Idle;
                            p.need_inputs.clear();
                            cx.notify();
                        })))
                        .child(page::button("mcp-import-add", "Add", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.add_found(cx)))),
                );
            }
        }
        card.into_any_element()
    }

    fn server_row(&self, server: &Managed, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let root = self.project_path().map(PathBuf::from);
        let here = root.as_ref().is_some_and(|r| server.enabled_for(r, r));
        let scope = if server.all_projects {
            if server.off_in.is_empty() { "Every project".to_string() } else { format!("Every project except {}", short_list(&server.off_in)) }
        } else if server.projects.is_empty() {
            "No project yet".to_string()
        } else {
            short_list(&server.projects)
        };
        let name = server.name.clone();
        let id = |what: &str| SharedString::from(format!("mcp-{what}-{name}"));
        let mut row = v_flex()
            .gap(px(6.))
            .pb(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name.clone()))
                            .when(!server.summary.is_empty(), |c| c.child(div().text_size(px(12.)).child(server.summary.clone())))
                            .child(page::note(server.transport.summary(), cx))
                            .child(page::note(scope, cx)),
                    )
                    .when(root.is_some(), |r| {
                        let n = name.clone();
                        r.child(page::chip(id("here"), if here { "On Here" } else { "Off Here" }, here, cx, cx.listener(move |p, _, _, cx| p.toggle_here(n.clone(), !here, cx))))
                    })
                    .child({
                        let (n, all) = (name.clone(), server.all_projects);
                        page::chip(id("all"), "Every Project", all, cx, cx.listener(move |p, _, _, cx| p.toggle_all(n.clone(), !all, cx)))
                    })
                    .child({
                        let n = name.clone();
                        let running = matches!(self.tests.get(&name), Some(None));
                        page::button(id("test"), "Test", Look::Plain, !running, cx, cx.listener(move |p, _, _, cx| p.test(n.clone(), cx)))
                    })
                    .child({
                        let n = name.clone();
                        page::button(id("edit"), "Edit", Look::Plain, true, cx, cx.listener(move |p, _, _, cx| p.edit(&n, cx)))
                    })
                    .child({
                        let n = name.clone();
                        page::button(id("remove"), "Remove", Look::Danger, true, cx, cx.listener(move |p, _, _, cx| p.remove(n.clone(), cx)))
                    }),
            );
        match self.tests.get(&name) {
            Some(None) => row = row.child(page::note("Starting it…", cx)),
            Some(Some(Ok(report))) => {
                let tools: Vec<&str> = report.tools.iter().map(|t| t.name.as_str()).collect();
                row = row.child(page::note(format!("Started ({}). {} tools: {}", report.server, tools.len(), tools.join(", ")), cx));
            }
            Some(Some(Err(e))) => row = row.child(page::error(e.clone())),
            None => {}
        }
        row.into_any_element()
    }

    fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let all = self.all_projects;
        let scope = match self.project_path() {
            Some(p) => format!("On for {}", short(&p)),
            None => "On for no project yet".to_string(),
        };
        page::card(cx)
            .child(page::field("Name", Input::new(&self.name), cx))
            .child(page::field("Command or URL", Input::new(&self.target), cx))
            .child(page::field("Arguments", Input::new(&self.args), cx))
            .child(page::field("Env or headers", Input::new(&self.pairs), cx))
            .child(
                h_flex()
                    .pl(px(130.))
                    .gap(px(8.))
                    .child(page::chip("mcp-form-here", scope, !all, cx, cx.listener(|p, _, _, cx| { p.all_projects = false; cx.notify(); })))
                    .child(page::chip("mcp-form-all", "Every Project", all, cx, cx.listener(|p, _, _, cx| { p.all_projects = true; cx.notify(); })))
                    .child(div().flex_1())
                    .child(page::button("mcp-save", "Save", Look::Primary, true, cx, cx.listener(|p, _, _, cx| p.save(cx)))),
            )
            .child(page::note(
                "A command starts the server on the agent's computer (stdio); an https:// address is a streamable HTTP server. \
                 Write ${VAR} for a key from your environment rather than the key itself. Saving a name that exists replaces it.",
                cx,
            ))
            .into_any_element()
    }
}

/// The transport the Add form describes.
fn form_server(name: &str, target: &str, args: &str, pairs: &str) -> Result<Transport, String> {
    mcp::check_name(name)?;
    if target.is_empty() {
        return Err("Give a command or an address".into());
    }
    let http = target.starts_with("http://") || target.starts_with("https://");
    let sep = if http { ':' } else { '=' };
    let map: BTreeMap<String, String> = pairs
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once(sep).ok_or_else(|| format!("{p:?} is not {}", if http { "Name: value" } else { "KEY=value" }))?;
            Ok((k.trim().to_string(), v.trim().to_string()))
        })
        .collect::<Result<_, String>>()?;
    Ok(if http {
        Transport::Http { url: target.to_string(), headers: map }
    } else {
        Transport::Stdio { command: target.to_string(), args: args.split_whitespace().map(str::to_string).collect(), env: map }
    })
}

fn short(path: &str) -> String {
    Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

fn short_list(paths: &[String]) -> String {
    paths.iter().map(|p| short(p)).collect::<Vec<_>>().join(", ")
}

impl Render for McpPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some([name, target, args, pairs]) = self.fill.take() {
            for (input, text) in [(&self.name, name), (&self.target, target), (&self.args, args), (&self.pairs, pairs)] {
                input.update(cx, |st, cx| st.set_value(text, window, cx));
            }
        }
        if std::mem::take(&mut self.fill_url) {
            self.repo_url.update(cx, |st, cx| st.set_value("", window, cx));
        }
        if let Import::Found(d) = &self.import
            && self.need_inputs.len() != d.needs.len()
        {
            self.need_inputs = d
                .needs
                .iter()
                .map(|n| {
                    let hint = if n.description.is_empty() { format!("Value, or empty for ${{{}}}", n.name) } else { mcp_import::clip(&n.description, 90) };
                    (n.name.clone(), cx.new(|cx| InputState::new(window, cx).placeholder(hint).masked(n.secret)))
                })
                .collect();
        }
        let mut body = page::frame("mcp", "MCP Servers", Some("Tools every agent gets: Claude Code, Codex and opencode, per project or everywhere.".into()), cx);
        if let Some(e) = self.error.clone() {
            body = body.child(page::error(e));
        }
        if !self.projects.is_empty() {
            let mut chips = h_flex().gap(px(6.)).flex_wrap();
            for (i, path) in self.projects.iter().enumerate() {
                chips = chips.child(page::chip(SharedString::from(format!("mcp-project-{i}")), short(path), self.project == Some(i), cx, cx.listener(move |p, _, _, cx| {
                    p.project = Some(i);
                    p.reload(cx);
                })));
            }
            body = body.child(page::section("Project", cx)).child(chips);
        }
        let mut managed = page::card(cx);
        if self.servers.is_empty() {
            managed = managed.child(page::note("None yet. Add one below; agents started or resumed afterwards get it.", cx));
        }
        for server in &self.servers {
            managed = managed.child(self.server_row(server, cx));
        }
        managed = managed.child(page::note(
            "Project memory (hindsight, on the Memory page) and each task source's server are added the same way. Applies to agents started or resumed after a change.",
            cx,
        ));
        let mut agents = page::card(cx);
        if self.configured.is_empty() {
            agents = agents.child(page::note("Claude Code and Codex have none configured for this project.", cx));
        }
        for c in &self.configured {
            agents = agents.child(
                v_flex()
                    .child(h_flex().gap(px(8.)).child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(c.name.clone())).child(page::note(c.agent, cx)))
                    .child(page::note(c.summary.clone(), cx))
                    .child(page::note(c.source.clone(), cx)),
            );
        }
        agents = agents.child(page::note("Read-only: BC Agents never changes these files. Each agent uses its own as before.", cx));
        body.child(page::section("BC Agents' Servers", cx))
            .child(managed)
            .child(page::section("Add from a Repository", cx))
            .child(self.import_card(cx))
            .child(page::section("Add or Change a Server", cx))
            .child(self.form(cx))
            .child(page::section("Configured by the Agents", cx))
            .child(agents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_reads_a_command_or_an_address() {
        let stdio = form_server("kaneo", "npx", "-y kaneo-mcp", "KANEO_TOKEN=${KANEO_TOKEN}; X=1").unwrap();
        assert_eq!(stdio, Transport::Stdio {
            command: "npx".into(),
            args: vec!["-y".into(), "kaneo-mcp".into()],
            env: BTreeMap::from([("KANEO_TOKEN".into(), "${KANEO_TOKEN}".into()), ("X".into(), "1".into())]),
        });
        let http = form_server("k", "https://k.example/mcp", "", "Authorization: Bearer ${T}").unwrap();
        assert_eq!(http, Transport::Http { url: "https://k.example/mcp".into(), headers: BTreeMap::from([("Authorization".into(), "Bearer ${T}".into())]) });
        assert!(form_server("bad name", "npx", "", "").is_err());
        assert!(form_server("k", "", "", "").is_err());
        assert!(form_server("k", "npx", "", "NOVALUE").is_err());
    }
}
