//! The main window: an Apple-style sidebar of projects (Starred / Frequent / Recent / All Projects) and their
//! conversations, and the open conversations as tabs, each a native terminal attached to its psmux/tmux session.

use crate::model::{self, Conversation, Project, Section};
use bca::status::Status;
use bca_app_core::AppCore;
use bca_app_core::events::Event;
use bca_term::{GridSize, Session, TerminalView};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Hsla, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, actions, div, prelude::*, px, rgb,
};
use gpui_component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::{ActiveTheme, Icon, IconName, WindowExt, h_flex, v_flex};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

mod branches;
mod suspend;
mod taskdetails;

actions!(bca, [ToggleSwitcher, NewTask, NewGoal, StartLead, JumpWaiting, PreviewFile, ToggleChanges]);

/// What a tab shows: a conversation's terminal, or one of the app's own pages.
enum TabView {
    Terminal(Entity<TerminalView>),
    Page(gpui::AnyView),
}

/// The app's own pages, one tab each.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    Progress,
    Goals,
    Leads,
    Bots,
    Automations,
    Remote,
    Machines,
    Memory,
    Mcp,
    Sources,
    Settings,
    Welcome,
    Checklist,
    FindProjects,
    FreeMemory,
}

impl PageKind {
    fn key(self) -> &'static str {
        match self {
            PageKind::Progress => "page:progress",
            PageKind::Goals => crate::goals::KEY,
            PageKind::Leads => crate::lead::KEY,
            PageKind::Bots => "page:bots",
            PageKind::Automations => "page:automations",
            PageKind::Remote => "page:remote",
            PageKind::Memory => "page:memory",
            PageKind::Machines => "page:machines",
            PageKind::Mcp => "page:mcp",
            PageKind::Sources => "page:sources",
            PageKind::Settings => "page:settings",
            PageKind::Welcome => crate::welcome::KEY,
            PageKind::Checklist => "page:checklist",
            PageKind::FindProjects => crate::findprojects::KEY,
            PageKind::FreeMemory => crate::freememory::KEY,
        }
    }

    fn title(self) -> &'static str {
        match self {
            PageKind::Progress => "Progress",
            PageKind::Goals => "Goals",
            PageKind::Leads => "Leads",
            PageKind::Bots => "Bots",
            PageKind::Automations => "Automations",
            PageKind::Remote => "Remote Access",
            PageKind::Memory => "Memory",
            PageKind::Machines => "Machines",
            PageKind::Mcp => "MCP Servers",
            PageKind::Sources => "Task Sources",
            PageKind::Settings => "Settings",
            PageKind::Welcome => "Welcome",
            PageKind::Checklist => "Setup Checklist",
            PageKind::FindProjects => "Find Projects",
            PageKind::FreeMemory => "Free Memory",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            PageKind::Progress => "list-checks",
            PageKind::Goals => "goal",
            PageKind::Leads => "milestone",
            PageKind::Bots => "bot",
            PageKind::Automations => "calendar-clock",
            PageKind::Remote => "monitor-smartphone",
            PageKind::Memory => "brain",
            PageKind::Machines => "server",
            PageKind::Mcp => "plug",
            PageKind::Sources => "kanban",
            PageKind::Settings => "settings",
            PageKind::Welcome => "hand",
            PageKind::Checklist => "clipboard-check",
            PageKind::FindProjects => "folder-search",
            PageKind::FreeMemory => "memory-stick",
        }
    }
}

const FILE_KEY: &str = "file:";

#[derive(Clone, Copy)]
enum SwitcherCommand {
    Page(PageKind),
    PreviewFile,
    NewTask,
    NewGoal,
    StartLead,
}

/// The switcher's Commands group: label, icon, what it does.
const SWITCHER_COMMANDS: [(&str, &str, SwitcherCommand); 18] = [
    ("New Task…", "plus", SwitcherCommand::NewTask),
    ("New Goal…", "goal", SwitcherCommand::NewGoal),
    ("Preview File…", "file-search", SwitcherCommand::PreviewFile),
    ("Progress", "list-checks", SwitcherCommand::Page(PageKind::Progress)),
    ("Goals", "goal", SwitcherCommand::Page(PageKind::Goals)),
    ("Start Lead…", "milestone", SwitcherCommand::StartLead),
    ("Leads", "milestone", SwitcherCommand::Page(PageKind::Leads)),
    ("Project Manager and Bots", "bot", SwitcherCommand::Page(PageKind::Bots)),
    ("Daily Analysis", "calendar-check", SwitcherCommand::Page(PageKind::Bots)),
    ("Automations", "calendar-clock", SwitcherCommand::Page(PageKind::Automations)),
    ("Remote Access", "monitor-smartphone", SwitcherCommand::Page(PageKind::Remote)),
    ("Memory", "brain", SwitcherCommand::Page(PageKind::Memory)),
    ("Machines", "server", SwitcherCommand::Page(PageKind::Machines)),
    ("MCP Servers", "plug", SwitcherCommand::Page(PageKind::Mcp)),
    ("Task Sources", "kanban", SwitcherCommand::Page(PageKind::Sources)),
    ("Setup Checklist", "clipboard-check", SwitcherCommand::Page(PageKind::Checklist)),
    ("Find Projects…", "folder-search", SwitcherCommand::Page(PageKind::FindProjects)),
    ("Free Memory…", "memory-stick", SwitcherCommand::Page(PageKind::FreeMemory)),
];

/// A joined machine in the sidebar: its conversations as it last listed them.
struct RemoteMachine {
    mac: bca_app_core::remote::RemoteMac,
    online: bool,
    conversations: Vec<RemoteConversation>,
}

struct RemoteConversation {
    name: String,
    title: String,
    kind: String,
    status: Status,
}

/// The tab key of a conversation on another machine.
fn remote_key(host: &str, name: &str) -> String {
    format!("remote:{host}:{name}")
}

struct OpenTab {
    /// The conversation's agent name, `page:<name>` or `file:<path>`.
    agent: String,
    title: SharedString,
    view: TabView,
    /// The attach client ended (the agent quit or the session went away).
    exited: bool,
    /// A conversation's Changes tab, made the first time it is shown.
    changes: Option<Entity<crate::changes::ChangesView>>,
    /// The Changes tab is shown in place of the terminal.
    show_changes: bool,
}

impl OpenTab {
    fn is_page(&self) -> bool {
        matches!(self.view, TabView::Page(_))
    }
}

pub struct Workspace {
    core: Arc<AppCore>,
    sections: Vec<Section>,
    tabs: Vec<OpenTab>,
    active: Option<usize>,
    error: Option<SharedString>,
    /// What the last branch action did (or is doing), shown where errors are.
    notice: Option<SharedString>,
    /// Each conversation's branch and pull request, read in the background (`branches`).
    git: bca_app_core::gitflow::Snapshot,
    /// The quick switcher (Ctrl+Shift+P / ⌘P) while it is open.
    switcher: Option<Entity<CommandState>>,
    /// A notification was clicked: open this conversation on the next render (it needs the window).
    pending_jump: Option<String>,
    /// The latest agent list from the core (status, what each waits for).
    agents: Vec<bca_app_core::agents::AgentView>,
    notifier: crate::attention::Notifier,
    limits: bca_app_core::limits::Limits,
    resources: Option<bca_app_core::resources::Resources>,
    power: Option<bca_app_core::power::Status>,
    /// Conversations whose messages match the switcher's query (searched in the background).
    search_hits: Vec<bca_app_core::search::Hit>,
    /// Agent CLIs on this machine, for the Get Started checklist (read at start and after each setup action).
    clis: Vec<bca::clis::Found>,
    /// The New Task sheet while it is open.
    new_task: Option<Entity<crate::newtask::NewTaskSheet>>,
    /// The New Goal sheet while it is open.
    new_goal: Option<Entity<crate::goals::NewGoalSheet>>,
    start_lead: Option<Entity<crate::lead::StartLeadSheet>>,
    /// Leads, read every few seconds: their requests wait for you.
    leads: Vec<bca_app_core::leads::Lead>,
    /// Requests already notified (Lead, request).
    leads_notified: std::collections::BTreeSet<String>,
    /// Goal runs, read every few seconds: their blocked sub-goals wait for you.
    goal_runs: Vec<bca_app_core::goalruns::Run>,
    /// Blocked sub-goals already notified (run, sub-goal, session count).
    goals_notified: std::collections::BTreeSet<String>,
    /// The update chip in the status bar (launch check and Settings → Check for Updates…).
    updater: Entity<crate::updater::Updater>,
    /// Terminals send the files clicked in them here (their handler has no access to the window).
    file_opens: std::sync::mpsc::Sender<(String, String)>,
    /// Joined machines and their conversations, read every ten seconds.
    machines: Vec<RemoteMachine>,
    focus: FocusHandle,
}

impl Workspace {
    pub fn new(core: Arc<AppCore>, events: Receiver<Event>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sections = model::build(&core);
        let (file_opens, opened_files) = std::sync::mpsc::channel::<(String, String)>();
        // Changes arrive as events from the core's watchers (agents, limits, keep-awake, notification clicks).
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let mut agents = None;
                let mut jump = None;
                let mut limits = None;
                let mut power = None;
                let mut update = None;
                let clicked: Vec<(String, String)> = opened_files.try_iter().collect();
                if !clicked.is_empty() {
                    let alive = this.update_in(cx, |ws, window, cx| {
                        for (target, cwd) in clicked {
                            ws.open_clicked(&target, &cwd, window, cx);
                        }
                    });
                    if alive.is_err() {
                        return;
                    }
                }
                loop {
                    match events.try_recv() {
                        Ok(Event::Agents(list)) => agents = Some(list),
                        Ok(Event::NotifyJump { agent }) => jump = Some(agent),
                        Ok(Event::Limits(l)) => limits = Some(l),
                        Ok(Event::PowerChanged(p)) => power = Some(p),
                        Ok(Event::UpdateAvailable(a)) => update = Some(a),
                        Ok(_) => {}
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
                if agents.is_none() && jump.is_none() && limits.is_none() && power.is_none() && update.is_none() {
                    continue;
                }
                let alive = this.update_in(cx, |ws, window, cx| {
                    if let Some(list) = agents {
                        for a in ws.notifier.changes(&list, window.is_window_active()) {
                            let _ = ws.core.notify_send(a.name.clone(), crate::attention::title_of(a), crate::attention::body_of(a));
                        }
                        ws.agents = list;
                        ws.sections = model::build(&ws.core);
                        ws.drop_exited_terminals(cx);
                    }
                    if let Some(l) = limits {
                        ws.limits = l;
                    }
                    if let Some(p) = power {
                        ws.power = Some(p);
                    }
                    if let Some(a) = update {
                        ws.updater.update(cx, |u, cx| u.offer(a, cx));
                    }
                    if let Some(agent) = jump {
                        window.activate_window();
                        // An automation's or a custom bot's notification opens its page.
                        match agent.strip_prefix("automation:") {
                            Some(id) if id.starts_with("bot:") => ws.open_page(PageKind::Bots, window, cx),
                            Some(_) => ws.open_page(PageKind::Automations, window, cx),
                            None => ws.open_agent(&agent, window, cx),
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        // Installed agent CLIs for the Get Started checklist (a PATH walk and a sign-in check each).
        let clis_core = core.clone();
        cx.spawn(async move |this, cx| {
            let report = cx.background_executor().spawn(async move { clis_core.clis_report() }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |ws, cx| {
                ws.clis = report.agents;
                cx.notify();
            });
        })
        .detach();
        // Other machines' conversations, every ten seconds, for the sidebar (one encrypted round trip each).
        let fleet_core = core.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let core = fleet_core.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move {
                        let Some(remote) = bca_app_core::fleet::remote_bin() else { return Vec::new() };
                        let home = core.cfg.home.clone();
                        core.remote_macs_load()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|mac| {
                                let listed = bca_app_core::fleet::agents(&home, &remote, &mac);
                                let online = listed.is_ok();
                                let conversations = listed
                                    .unwrap_or_default()
                                    .iter()
                                    .filter_map(|a| {
                                        let status: Status = serde_json::from_value(a["status"].clone()).ok()?;
                                        let name = a["name"].as_str()?.to_string();
                                        let title = a["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(&name).to_string();
                                        (status != Status::Exited).then(|| RemoteConversation {
                                            name,
                                            title,
                                            kind: a["kind"].as_str().unwrap_or_default().to_string(),
                                            status,
                                        })
                                    })
                                    .collect();
                                RemoteMachine { mac, online, conversations }
                            })
                            .collect()
                    })
                    .await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |ws, cx| {
                    ws.machines = read;
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(10)).await;
            }
        })
        .detach();
        // Memory: read every five seconds off the UI thread (a process walk).
        let mem_core = core.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let core = mem_core.clone();
                let r = cx.background_executor().spawn(async move { core.resources_get() }).await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |ws, cx| {
                    ws.resources = Some(r);
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(5)).await;
            }
        })
        .detach();
        Self::watch_branches(core.clone(), cx);
        Self::watch_goals(core.clone(), cx);
        Self::watch_leads(core.clone(), cx);
        let agents = core.agents_list();
        let (limits, power) = (core.limits_get(), core.power_get().ok());
        Workspace {
            updater: cx.new(|_| crate::updater::Updater::new()),
            core,
            sections,
            tabs: Vec::new(),
            active: None,
            error: None,
            notice: None,
            git: Default::default(),
            switcher: None,
            pending_jump: None,
            agents,
            notifier: crate::attention::Notifier::default(),
            limits,
            resources: None,
            power,
            search_hits: Vec::new(),
            clis: Vec::new(),
            new_task: None,
            new_goal: None,
            start_lead: None,
            leads: Vec::new(),
            leads_notified: Default::default(),
            goal_runs: Vec::new(),
            goals_notified: Default::default(),
            file_opens,
            machines: Vec::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.sections = model::build(&self.core);
        cx.notify();
    }

    /// A plain terminal whose shell has ended (a setup step that finished, a shell you typed `exit` in) has nothing to
    /// return to: its tab closes and it leaves the sidebar, and its task goes too once it has nothing else. Agents
    /// stay, since an exited agent conversation can be resumed.
    fn drop_exited_terminals(&mut self, cx: &mut Context<Self>) {
        let ended: Vec<(String, String)> = self
            .all_projects()
            .flat_map(|p| &p.conversations)
            .filter(|c| c.kind_id == "terminal" && c.status == Status::Exited)
            .map(|c| (c.agent.clone(), c.task.clone()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if ended.is_empty() {
            return;
        }
        self.remove_conversations(ended, "Could not tidy up an ended terminal", cx);
    }

    /// Ends `ended` (agent, task) for good: their tabs close, they leave the sidebar, and a task left with nothing
    /// goes too. A failure is shown after `what`.
    fn remove_conversations(&mut self, ended: Vec<(String, String)>, what: &'static str, cx: &mut Context<Self>) {
        for (agent, _) in &ended {
            if let Some(i) = self.tabs.iter().position(|t| &t.agent == agent) {
                self.close_tab(i, cx);
            }
        }
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let failed = cx
                .background_executor()
                .spawn(async move {
                    let mut failed = None;
                    for (agent, task) in ended {
                        match core.agent_kill(&agent) {
                            Ok(file) if file.tasks.iter().any(|t| t.id == task && t.agents.is_empty()) => {
                                if let Err(e) = core.task_delete(&task) {
                                    failed = Some(e);
                                }
                            }
                            Ok(_) => {}
                            Err(e) => failed = Some(e),
                        }
                    }
                    failed
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |ws, cx| {
                if let Some(e) = failed {
                    ws.error = Some(format!("{what}: {e}").into());
                }
                ws.refresh(cx);
            });
        })
        .detach();
    }

    fn all_projects(&self) -> impl Iterator<Item = &Project> {
        self.sections.iter().flat_map(|s| s.projects.iter())
    }

    fn open(&mut self, conv: &Conversation, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.all_projects().find(|p| p.conversations.iter().any(|c| c.agent == conv.agent)).map(|p| p.path.clone()) {
            let _ = self.core.project_opened(&path);
        }
        self.core.notify_remove(std::slice::from_ref(&conv.agent));
        if conv.suspended {
            self.resume_task(&conv.task, cx);
        }
        // One that cannot come back is not left as a grey row that fails every time: it leaves the sidebar.
        if let Err(e) = crate::freememory::reopen_exited(&self.core, &conv.agent, conv.status)
            && !still_running(&conv.agent)
        {
            self.remove_conversations(vec![(conv.agent.clone(), conv.task.clone())], "Could not remove it from the sidebar", cx);
            self.error = Some(format!("{} could not be reopened, so it was removed from the sidebar ({e}).", conv.title).into());
            cx.notify();
            return;
        }
        if let Some(i) = self.tabs.iter().position(|t| t.agent == conv.agent) {
            self.active = Some(i);
            cx.notify();
            return;
        }
        let tmux = bca::tmux::Tmux::from_env();
        let record = bca::agent::load(&conv.agent).ok().flatten();
        let cwd = record.as_ref().map(|r| r.cwd.clone()).unwrap_or_default();
        if record.is_none() {
            self.remove_conversations(vec![(conv.agent.clone(), conv.task.clone())], "Could not remove it from the sidebar", cx);
            self.error = Some(format!("{} no longer exists, so it was removed from the sidebar.", conv.title).into());
            cx.notify();
            return;
        }
        let target = record
            .ok_or_else(|| format!("{} has no record", conv.agent))
            .and_then(|rec| bca::app_session::attachment_target(&tmux, &rec).map_err(|e| e.to_string()));
        let (session, _pane) = match target {
            Ok(t) => t,
            Err(e) => {
                self.error = Some(format!("Could not open {}: {e}", conv.title).into());
                cx.notify();
                return;
            }
        };
        let bin = tmux.bin().to_string_lossy().into_owned();
        match Session::spawn(&bin, &["-L", &tmux.socket, "attach", "-t", &session], GridSize { cols: 120, rows: 34 }) {
            Ok(s) => {
                let opens = self.file_opens.clone();
                let view = cx.new(|cx| {
                    let mut view = TerminalView::new(s, window, cx);
                    // Ctrl/Cmd+click on a link or file path: files BC Agents can show open in a file tab, the rest in
                    // their default app (browser, editor, Explorer/Finder). See `open_clicked`.
                    view.set_on_open(move |target| {
                        let _ = opens.send((target, cwd.clone()));
                    });
                    view
                });
                let agent = conv.agent.clone();
                cx.subscribe(&view, move |ws, _, event: &bca_term::TerminalEvent, cx| {
                    if let bca_term::TerminalEvent::Exited = event
                        && let Some(tab) = ws.tabs.iter_mut().find(|t| t.agent == agent)
                    {
                        tab.exited = true;
                        cx.notify();
                    }
                })
                .detach();
                self.tabs.push(OpenTab {
                    agent: conv.agent.clone(),
                    title: conv.title.clone().into(),
                    view: TabView::Terminal(view),
                    exited: false,
                    changes: None,
                    show_changes: false,
                });
                self.active = Some(self.tabs.len() - 1);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Could not start the terminal: {e}").into()),
        }
        cx.notify();
    }

    /// Opens a conversation on another machine in a terminal tab (`bca remote attach` in it).
    fn open_remote(&mut self, mac: &bca_app_core::remote::RemoteMac, name: &str, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let key = remote_key(&mac.host, name);
        if self.activate_key(&key, cx) {
            return;
        }
        let Some(remote) = bca_app_core::fleet::remote_bin() else {
            self.error = Some("bca-remote was not found, so other machines cannot be reached.".into());
            cx.notify();
            return;
        };
        let (program, args, env) = bca_app_core::fleet::attach_command(&self.core.cfg.home, &remote, mac, name);
        let mut command = bca_term::CommandBuilder::new(&program);
        command.args(&args);
        for (key, value) in &env {
            command.env(key, value);
        }
        match Session::spawn_command(command, GridSize { cols: 120, rows: 34 }) {
            Ok(s) => {
                let view = cx.new(|cx| TerminalView::new(s, window, cx));
                let watched = key.clone();
                cx.subscribe(&view, move |ws, _, event: &bca_term::TerminalEvent, cx| {
                    if let bca_term::TerminalEvent::Exited = event
                        && let Some(tab) = ws.tabs.iter_mut().find(|t| t.agent == watched)
                    {
                        tab.exited = true;
                        cx.notify();
                    }
                })
                .detach();
                let title = format!("{title} · {}", mac.name);
                self.tabs.push(OpenTab { agent: key, title: title.into(), view: TabView::Terminal(view), exited: false, changes: None, show_changes: false });
                self.active = Some(self.tabs.len() - 1);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Could not start the terminal: {e}").into()),
        }
        cx.notify();
    }

    /// The conversations on joined machines, one section per machine.
    fn machine_sections(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let current = self.active.and_then(|a| self.tabs.get(a)).map(|t| t.agent.clone());
        let mut out = Vec::new();
        for m in &self.machines {
            let label = if m.online { format!("On {}", m.mac.name) } else { format!("On {} (not answering)", m.mac.name) };
            out.push(Self::section_label(&label, cx));
            for (i, c) in m.conversations.iter().enumerate() {
                let key = remote_key(&m.mac.host, &c.name);
                let active = current.as_deref() == Some(key.as_str());
                let (mac, name, title) = (m.mac.clone(), c.name.clone(), c.title.clone());
                out.push(
                    h_flex()
                        .id(SharedString::from(format!("remote-{}-{i}", m.mac.host)))
                        .ml(px(8.))
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .when(active, |r| r.bg(selected_bg(&theme)).text_color(selected_fg(&theme)))
                        .hover({
                            let theme = theme.clone();
                            move |s| if active { s } else { s.bg(hover_bg(&theme)) }
                        })
                        .child(div().size(px(7.)).rounded_full().bg(Self::status_color(c.status)))
                        .child(crate::agentcards::mark(&c.kind, &c.kind, 14., cx))
                        .child(div().flex_1().truncate().child(c.title.clone()))
                        .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(c.kind.clone()))
                        .on_click(cx.listener(move |ws, _, window, cx| ws.open_remote(&mac, &name, &title, window, cx)))
                        .into_any_element(),
                );
            }
        }
        out
    }

    fn open_agent(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut conv = self.all_projects().flat_map(|p| p.conversations.iter()).find(|c| c.agent == agent).cloned();
        if conv.is_none() {
            // Just started (a role, a bot): the sidebar may not list it yet.
            self.sections = model::build(&self.core);
            conv = self.all_projects().flat_map(|p| p.conversations.iter()).find(|c| c.agent == agent).cloned();
        }
        let conv = conv.unwrap_or_else(|| Conversation {
            agent: agent.to_string(),
            title: agent.to_string(),
            kind: String::new(),
            kind_id: String::new(),
            status: Status::Starting,
            task: String::new(),
            auto_feedback: false,
            suspended: false,
            isolated: false,
        });
        self.open(&conv, window, cx);
    }

    // ---- Pages and file tabs -------------------------------------------------------------------------------------

    fn activate_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match self.tabs.iter().position(|t| t.agent == key) {
            Some(i) => {
                self.active = Some(i);
                cx.notify();
                true
            }
            None => false,
        }
    }

    fn push_page(&mut self, key: String, title: SharedString, view: gpui::AnyView, cx: &mut Context<Self>) {
        self.tabs.push(OpenTab { agent: key, title, view: TabView::Page(view), exited: false, changes: None, show_changes: false });
        self.active = Some(self.tabs.len() - 1);
        self.error = None;
        cx.notify();
    }

    /// What every page asks of the workspace.
    fn on_page_event(&mut self, event: &crate::page::PageEvent, window: &mut Window, cx: &mut Context<Self>) {
        use crate::page::PageEvent;
        match event {
            PageEvent::OpenAgent(agent) => {
                self.sections = model::build(&self.core);
                self.open_agent(agent, window, cx);
            }
            PageEvent::OpenFile(path) => self.open_file(path, None, window, cx),
            PageEvent::Refresh => self.refresh(cx),
            PageEvent::Error(e) => {
                self.error = Some(e.clone().into());
                cx.notify();
            }
            PageEvent::NewGoal => self.open_new_goal(window, cx),
            PageEvent::StartLead => self.open_start_lead(window, cx),
            PageEvent::OpenChanges(agent) => {
                self.sections = model::build(&self.core);
                self.show_changes(agent, true, window, cx);
            }
            PageEvent::Close(key) => {
                if let Some(i) = self.tabs.iter().position(|t| t.agent == *key) {
                    self.close_tab(i, cx);
                }
            }
            PageEvent::OpenAutomations => self.open_page(PageKind::Automations, window, cx),
        }
    }

    pub fn open_page(&mut self, kind: PageKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.activate_key(kind.key(), cx) {
            return;
        }
        let core = self.core.clone();
        let agents = crate::page::installed_agents(&self.clis);
        let view: gpui::AnyView = match kind {
            PageKind::Progress => {
                let page = cx.new(|cx| crate::progress::ProgressPage::new(core, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Goals => {
                let page = cx.new(|cx| crate::goals::GoalsPage::new(core, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Leads => {
                let page = cx.new(|cx| crate::lead::LeadsPage::new(core, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Bots => {
                let known = self.all_projects().map(|p| p.path.clone()).collect();
                let page = cx.new(|cx| crate::bots::BotsPage::new(core, agents, known, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Automations => {
                let known = self.all_projects().map(|p| p.path.clone()).collect();
                let page = cx.new(|cx| crate::automations::AutomationsPage::new(core, known, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Remote => {
                let page = cx.new(|cx| crate::remote::RemotePage::new(core, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Memory => cx.new(|cx| crate::memory::MemoryPage::new(core, window, cx)).into(),
            PageKind::Machines => {
                let page = cx.new(|cx| crate::machines::MachinesPage::new(core, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Mcp => {
                let known = self.all_projects().map(|p| p.path.clone()).collect();
                let page = cx.new(|cx| crate::mcppage::McpPage::new(core, known, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Sources => {
                let known = self.all_projects().map(|p| p.path.clone()).collect();
                let page = cx.new(|cx| crate::sourcespage::SourcesPage::new(core, known, agents, window, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Settings => {
                let page = cx.new(|cx| crate::preferences::SettingsPage::new(core, self.updater.clone(), cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Welcome => {
                let page = cx.new(|cx| crate::welcome::WelcomePage::new(core, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::Checklist => {
                let page = cx.new(|cx| crate::setupcheck::ChecklistPage::new(core, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::FindProjects => {
                let known = self.all_projects().map(|p| p.path.clone()).collect();
                let page = cx.new(|cx| crate::findprojects::FindProjectsPage::new(core, known, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
            PageKind::FreeMemory => {
                let page = cx.new(|cx| crate::freememory::FreeMemoryPage::new(core, cx));
                cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
                page.into()
            }
        };
        self.push_page(kind.key().to_string(), kind.title().into(), view, cx);
    }

    /// A file in a file tab (one tab per file; an open one jumps to `line`).
    pub fn open_file(&mut self, path: &str, line: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        let key = format!("{FILE_KEY}{path}");
        if let Some(i) = self.tabs.iter().position(|t| t.agent == key) {
            self.active = Some(i);
            if let TabView::Page(view) = &self.tabs[i].view
                && let Ok(fp) = view.clone().downcast::<crate::preview::FilePreview>()
            {
                fp.update(cx, |fp, cx| fp.go_to(line, cx));
            }
            cx.notify();
            return;
        }
        let core = self.core.clone();
        let page = cx.new(|cx| crate::preview::FilePreview::new(core, path.to_string(), line, cx));
        cx.subscribe_in(&page, window, |ws, _, e, window, cx| ws.on_page_event(e, window, cx)).detach();
        let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).to_string();
        self.push_page(key, name.into(), page.into(), cx);
    }

    /// A link or path Ctrl/Cmd+clicked in a terminal whose agent works in `cwd`: web links and files BC Agents
    /// cannot show go to their default app; Markdown, text and images open in a file tab.
    fn open_clicked(&mut self, target: &str, cwd: &str, window: &mut Window, cx: &mut Context<Self>) {
        use bca_app_core::filepreview::{Kind, kind_of, split_location};
        let web = ["https://", "http://", "mailto:", "ftp://", "ssh://", "git://", "vscode://"].iter().any(|s| target.starts_with(s));
        if web {
            if let Err(e) = bca::platform::open_target(target) {
                self.error = Some(format!("Could not open {target}: {e}").into());
                cx.notify();
            }
            return;
        }
        let (written, line) = split_location(target);
        let home = bca::platform::home_dir().to_string_lossy().into_owned();
        let Some(found) = bca_app_core::files::resolve(&written, cwd, &home) else {
            self.error = Some(format!("Not found: {written}").into());
            cx.notify();
            return;
        };
        let shown_here = !found.is_dir
            && match kind_of(&found.path) {
                Kind::Markdown | Kind::Text | Kind::Image | Kind::Other => true,
                Kind::Word => bca_app_core::files::word_previewable(std::path::Path::new(&found.path)),
                _ => false,
            };
        if shown_here {
            self.open_file(&found.path, line, window, cx);
        } else if let Err(e) = self.core.path_open(&found.path) {
            self.error = Some(e.into());
            cx.notify();
        }
    }

    /// Shows conversation `agent`'s Changes tab (`on`) or its terminal, opening its tab first. The Changes tab is
    /// made the first time and read again each time it is shown.
    pub fn show_changes(&mut self, agent: &str, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.activate_key(agent, cx) {
            self.open_agent(agent, window, cx);
        }
        let Some(i) = self.tabs.iter().position(|t| t.agent == agent && matches!(t.view, TabView::Terminal(_))) else { return };
        let core = self.core.clone();
        let tab = &mut self.tabs[i];
        tab.show_changes = on;
        if on {
            match &tab.changes {
                Some(view) => view.update(cx, |v, cx| v.refresh(cx)),
                None => tab.changes = Some(cx.new(|cx| crate::changes::ChangesView::new(core, agent.to_string(), window, cx))),
            }
            // As for the terminal below: the workspace holds focus until the Changes tab is drawn.
            if let Some(view) = tab.changes.clone() {
                let root = self.focus.clone();
                window.focus(&root, cx);
                window.on_next_frame(move |window, cx| {
                    if root.is_focused(window) {
                        view.update(cx, |v, cx| v.focus(window, cx));
                    }
                });
            }
        } else if let TabView::Terminal(view) = &tab.view {
            // The terminal is not drawn yet (the Changes tab was): hold focus on the workspace, always drawn, so ⌘D
            // keeps working, and hand it to the terminal once drawn unless something else took it meanwhile.
            let terminal = gpui::Focusable::focus_handle(view.read(cx), cx);
            let root = self.focus.clone();
            window.focus(&root, cx);
            window.on_next_frame(move |window, cx| {
                if root.is_focused(window) {
                    window.focus(&terminal, cx);
                }
            });
        }
        cx.notify();
    }

    /// ⌘D / Ctrl+Shift+D: switches the conversation in front between its terminal and its Changes tab.
    fn toggle_changes(&mut self, _: &ToggleChanges, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|a| self.tabs.get(a)).filter(|t| Self::has_changes(t)) else { return };
        let (agent, on) = (tab.agent.clone(), !tab.show_changes);
        self.show_changes(&agent, on, window, cx);
    }

    /// A local conversation's tab: it has a Changes tab (pages and other machines' conversations do not).
    fn has_changes(tab: &OpenTab) -> bool {
        matches!(tab.view, TabView::Terminal(_)) && !tab.agent.starts_with("remote:")
    }

    fn preview_file(&mut self, _: &PreviewFile, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Preview".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = bca::platform::simplify(path).to_string_lossy().into_owned();
            let _ = this.update_in(cx, |ws, window, cx| ws.open_file(&path, None, window, cx));
        })
        .detach();
    }

    fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        self.tabs.remove(i);
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(a) if a > i => Some(a - 1),
            Some(a) if a == i => Some(i.min(self.tabs.len() - 1)),
            other => other,
        };
        cx.notify();
    }

    /// ⌘W / Ctrl+W: closes the tab in front; its agent keeps running.
    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.active {
            self.close_tab(i, cx);
        }
    }

    /// ⌘T / Ctrl+Shift+T: the New Task sheet for the project of the conversation in front.
    pub fn add_agent_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = self.active.and_then(|a| self.tabs.get(a)).map(|t| t.agent.clone());
        let project = agent.and_then(|agent| {
            self.all_projects().find(|p| p.conversations.iter().any(|c| c.agent == agent)).map(|p| p.path.clone())
        });
        self.open_new_task(project, window, cx);
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.updater.update(cx, |u, cx| u.check_now(cx));
    }

    // ---- Projects ------------------------------------------------------------------------------------------------

    fn set_starred(&mut self, path: &str, on: bool, cx: &mut Context<Self>) {
        let path = path.to_string();
        if let Err(e) = self.core.projects_update(|p| p.star(&path, on)) {
            self.error = Some(e.into());
        }
        self.refresh(cx);
    }

    fn rename_project(&mut self, project: &Project, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(project.name.clone()));
        input.update(cx, |state, cx| state.focus(window, cx));
        let this = cx.entity().downgrade();
        let path = project.path.clone();
        let folder = path.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let (this, path) = (this.clone(), path.clone());
            dialog
                .title("Rename Project")
                .child(
                    v_flex()
                        .gap(px(10.))
                        .child(div().text_size(px(12.)).child(format!("Only the name in BC Agents changes. The folder stays {folder}.")))
                        .child(Input::new(&input)),
                )
                .on_ok(move |_, _, cx| {
                    let name = input.read(cx).value().to_string();
                    let _ = this.update(cx, |ws, cx| {
                        let alias = Some(name.trim()).filter(|n| !n.is_empty());
                        let path = path.clone();
                        if let Err(e) = ws.core.projects_update(|p| p.rename(&path, alias)) {
                            ws.error = Some(e.into());
                        }
                        ws.refresh(cx);
                    });
                    true
                })
        });
    }

    fn jump_waiting(&mut self, _: &JumpWaiting, window: &mut Window, cx: &mut Context<Self>) {
        let first = crate::attention::waiting(&self.agents).first().map(|a| a.name.clone());
        if let Some(agent) = first {
            self.open_agent(&agent, window, cx);
        }
    }

    fn waiting_section(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let waiting: Vec<bca_app_core::agents::AgentView> =
            crate::attention::waiting(&self.agents).into_iter().cloned().collect();
        let goals = crate::goals::waiting(&self.goal_runs);
        let requests = crate::lead::waiting(&self.leads);
        if waiting.is_empty() && goals.is_empty() && requests.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut col = v_flex().gap(px(2.)).child(Self::section_label("Waiting for You", cx));
        for (i, (lead, text)) in requests.into_iter().enumerate() {
            col = col.child(
                h_flex()
                    .id(("waiting-lead", i))
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .bg(rgb(0xff9500).opacity(0.1))
                    .hover({
                        let theme = theme.clone();
                        move |s| s.bg(hover_bg(&theme))
                    })
                    .child(crate::page::icon("milestone").size(px(13.)).text_color(rgb(0xff9500)))
                    .child(div().flex_1().truncate().font_weight(gpui::FontWeight::MEDIUM).child(text))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open_lead(&lead, window, cx))),
            );
        }
        for (i, (run, text, _)) in goals.into_iter().enumerate() {
            col = col.child(
                h_flex()
                    .id(("waiting-goal", i))
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .bg(rgb(0xff9500).opacity(0.1))
                    .hover({
                        let theme = theme.clone();
                        move |s| s.bg(hover_bg(&theme))
                    })
                    .child(crate::page::icon("goal").size(px(13.)).text_color(rgb(0xff9500)))
                    .child(div().flex_1().truncate().font_weight(gpui::FontWeight::MEDIUM).child(text))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open_goal(&run, window, cx))),
            );
        }
        for (i, a) in waiting.iter().enumerate() {
            let approval = a.status == Status::NeedsApproval;
            let name = a.name.clone();
            col = col.child(
                v_flex()
                    .id(("waiting", i))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(7.))
                    .bg(if approval { rgb(0xff9500).into() } else { theme.primary }.opacity(0.1))
                    .hover({
                        let theme = theme.clone();
                        move |s| s.bg(hover_bg(&theme))
                    })
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(div().size(px(7.)).rounded_full().bg(Self::status_color(a.status)))
                            .child(div().flex_1().truncate().font_weight(gpui::FontWeight::MEDIUM).child(crate::attention::title_of(a)))
                            .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(a.dir_name.clone())),
                    )
                    .child(div().pl(px(13.)).text_size(px(11.)).truncate().text_color(theme.muted_foreground).child(crate::attention::body_of(a)))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open_agent(&name, window, cx))),
            );
        }
        Some(col.into_any_element())
    }

    // ---- New task -------------------------------------------------------------------------------------------------

    fn new_task(&mut self, _: &NewTask, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_task(None, window, cx);
    }

    fn open_new_task(&mut self, project: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.core.clone();
        let sheet = cx.new(|cx| crate::newtask::NewTaskSheet::new(core, project, window, cx));
        cx.subscribe_in(&sheet, window, |ws, _, event: &crate::newtask::NewTaskEvent, window, cx| {
            ws.new_task = None;
            match event {
                crate::newtask::NewTaskEvent::Started(agent) => {
                    ws.sections = model::build(&ws.core);
                    ws.open_agent(agent, window, cx);
                }
                crate::newtask::NewTaskEvent::StartedOn(mac, name) => ws.open_remote(mac, name, name, window, cx),
                crate::newtask::NewTaskEvent::Cancelled => {}
            }
            cx.notify();
        })
        .detach();
        self.new_task = Some(sheet);
        cx.notify();
    }

    /// A Quick Task: a new empty folder `<home>/quick/quick-<date>-<time>` (anonymous, no Git), and the New Task sheet
    /// on it. Its first conversation puts it in the sidebar like any project.
    fn quick_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match quick_folder(&self.core.cfg.home.join("quick"), bca::agent::now_secs() as i64) {
            Ok(dir) => self.open_new_task(Some(dir), window, cx),
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
        }
    }

    // ---- Goals ----------------------------------------------------------------------------------------------------

    fn open_new_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = cx.new(|cx| crate::goals::NewGoalSheet::new(self.core.clone(), window, cx));
        cx.subscribe_in(&sheet, window, |ws, _, event: &crate::goals::NewGoalEvent, window, cx| {
            ws.new_goal = None;
            if let crate::goals::NewGoalEvent::Created(id) = event {
                ws.open_goal(id, window, cx);
            }
            cx.notify();
        })
        .detach();
        self.new_goal = Some(sheet);
        cx.notify();
    }

    /// The Goals page, showing run `id`.
    fn open_goal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_page(PageKind::Goals, window, cx);
        if let Some(TabView::Page(view)) = self.tabs.iter().find(|t| t.agent == crate::goals::KEY).map(|t| &t.view)
            && let Ok(page) = view.clone().downcast::<crate::goals::GoalsPage>()
        {
            page.update(cx, |p, cx| p.select(id, cx));
        }
    }

    // ---- Leads ----------------------------------------------------------------------------------------------------

    fn open_start_lead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = cx.new(|cx| crate::lead::StartLeadSheet::new(self.core.clone(), window, cx));
        cx.subscribe_in(&sheet, window, |ws, _, event: &crate::lead::StartLeadEvent, window, cx| {
            ws.start_lead = None;
            if let crate::lead::StartLeadEvent::Started(id) = event {
                ws.open_lead(id, window, cx);
            }
            cx.notify();
        })
        .detach();
        // The sheet is not drawn yet: hold focus on the workspace, then hand it to the goal once the sheet is drawn.
        let root = self.focus.clone();
        window.focus(&root, cx);
        let drawn = sheet.clone();
        window.on_next_frame(move |window, cx| {
            if root.is_focused(window) {
                drawn.update(cx, |s, cx| s.focus_goal(window, cx));
            }
        });
        self.start_lead = Some(sheet);
        cx.notify();
    }

    /// The Leads page, showing Lead `id`.
    fn open_lead(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_page(PageKind::Leads, window, cx);
        if let Some(TabView::Page(view)) = self.tabs.iter().find(|t| t.agent == crate::lead::KEY).map(|t| &t.view)
            && let Ok(page) = view.clone().downcast::<crate::lead::LeadsPage>()
        {
            page.update(cx, |p, cx| p.select(id, cx));
        }
    }

    /// Reads the Leads every three seconds off the UI thread; a new request for approval is notified once.
    fn watch_leads(core: Arc<AppCore>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let read = core.clone();
                let all = cx.background_executor().spawn(async move { bca_app_core::leads::list(&read.cfg) }).await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |ws, cx| {
                    for (lead, title, request) in bca_app_core::leads::pending(&all) {
                        if ws.leads_notified.insert(format!("{lead}/{}", request.id)) {
                            let session = all.iter().find(|l| l.id == lead).and_then(|l| l.shift.as_ref()).and_then(|s| s.agent.clone()).unwrap_or_default();
                            let _ = ws.core.notify_send(session, format!("Lead asks: {title}"), request.ask.label());
                        }
                    }
                    if ws.leads != all {
                        ws.leads = all;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
        .detach();
    }

    /// Reads the goal runs every three seconds off the UI thread; a sub-goal newly blocked is notified once.
    fn watch_goals(core: Arc<AppCore>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let read = core.clone();
                let runs = cx.background_executor().spawn(async move { bca_app_core::goalruns::list(&read.cfg) }).await;
                let Some(this) = this.upgrade() else { return };
                this.update(cx, |ws, cx| {
                    for (run, title, sg) in bca_app_core::goalruns::blocked(&runs) {
                        let key = format!("{run}/{}/{}", sg.item.id, sg.sessions.len());
                        if ws.goals_notified.insert(key) {
                            let session = sg.sessions.last().cloned().unwrap_or_default();
                            let why = sg.failure.as_deref().map(|f| bca::goals::engine::one_line(f, 160)).unwrap_or_default();
                            let _ = ws.core.notify_send(session, format!("Goal blocked: {title}"), format!("{}: {why}", sg.item.title));
                        }
                    }
                    if ws.goal_runs != runs {
                        ws.goal_runs = runs;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
        .detach();
    }

    // ---- Quick switcher ------------------------------------------------------------------------------------------

    fn toggle_switcher(&mut self, _: &ToggleSwitcher, window: &mut Window, cx: &mut Context<Self>) {
        self.search_hits.clear();
        if self.switcher.take().is_none() {
            let state = cx.new(|cx| CommandState::new(window, cx));
            state.update(cx, |st, cx| st.focus(window, cx));
            self.switcher = Some(state);
        }
        cx.notify();
    }

    /// Projects first, then their conversations; picking a project opens its first conversation.
    fn switcher_overlay(&self, state: &Entity<CommandState>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let projects: Vec<Project> = self.all_projects().cloned().collect();
        let conversations: Vec<(String, Conversation)> =
            projects.iter().flat_map(|p| p.conversations.iter().map(move |c| (p.name.clone(), c.clone()))).collect();
        let project_items = projects.iter().map(|p| {
            let count = p.conversations.len();
            CommandItem::new()
                .label(p.name.clone())
                .icon(if p.starred { IconName::Star } else { IconName::Folder })
                .keywords([p.parent.clone(), format!("{count} conversations")])
        });
        let conversation_items = conversations
            .iter()
            .map(|(project, c)| CommandItem::new().label(format!("{} — {project}", c.title)).keywords([c.kind.clone()]));
        let hits = self.search_hits.clone();
        let titles: std::collections::HashMap<String, String> = conversations.iter().map(|(p, c)| (c.agent.clone(), format!("{} — {p}", c.title))).collect();
        let hit_items = hits.iter().map(|h| {
            let title = titles.get(&h.agent).cloned().unwrap_or_else(|| h.agent.clone());
            let count = if h.count == 1 { "1 message".to_string() } else { format!("{} messages", h.count) };
            CommandItem::new().label(format!("{title} · {count}: {}", h.snippet)).icon(IconName::Search)
        });
        let this = cx.entity().downgrade();
        let close = this.clone();
        let searcher = this.clone();
        let commands = SWITCHER_COMMANDS.iter().map(|(label, icon, _)| {
            CommandItem::new().label(*label).icon(crate::page::icon(icon))
        });
        let mut palette = Command::new(state)
            .group(CommandGroup::new().label("Projects").items(project_items))
            .group(CommandGroup::new().label("Conversations").items(conversation_items))
            .group(CommandGroup::new().label("Commands").items(commands));
        if !hits.is_empty() {
            palette = palette.group(CommandGroup::new().label("In Messages").items(hit_items));
        }
        let palette = palette
            .on_query(move |query, _, cx| {
                let query = query.trim().to_string();
                let _ = searcher.update(cx, |ws, cx| {
                    if query.chars().count() < 2 {
                        ws.search_hits.clear();
                        cx.notify();
                        return;
                    }
                    let core = ws.core.clone();
                    cx.spawn(async move |this, cx| {
                        let q = query.clone();
                        let found = cx.background_executor().spawn(async move { core.search_conversations(&q) }).await;
                        let Some(this) = this.upgrade() else { return };
                        this.update(cx, |ws, cx| {
                            ws.search_hits = found;
                            cx.notify();
                        });
                    })
                    .detach();
                });
            })
            .placeholder("Go to a project or conversation")
            .highlight_matches(true)
            .max_h(px(420.))
            .on_confirm(move |path, window, cx| {
                let command = (path.section == 2).then(|| SWITCHER_COMMANDS.get(path.row).map(|c| c.2)).flatten();
                let target = match path.section {
                    0 => projects.get(path.row).and_then(|p| p.conversations.first()).map(|c| c.agent.clone()),
                    1 => conversations.get(path.row).map(|(_, c)| c.agent.clone()),
                    2 => None,
                    _ => hits.get(path.row).map(|h| h.agent.clone()),
                };
                let _ = this.update(cx, |ws, cx| {
                    ws.switcher = None;
                    ws.search_hits.clear();
                    if let Some(agent) = target {
                        ws.open_agent(&agent, window, cx);
                    }
                    match command {
                        Some(SwitcherCommand::Page(kind)) => ws.open_page(kind, window, cx),
                        Some(SwitcherCommand::PreviewFile) => ws.preview_file(&PreviewFile, window, cx),
                        Some(SwitcherCommand::NewTask) => ws.open_new_task(None, window, cx),
                        Some(SwitcherCommand::NewGoal) => ws.open_new_goal(window, cx),
                        Some(SwitcherCommand::StartLead) => ws.open_start_lead(window, cx),
                        None => {}
                    }
                    cx.notify();
                });
            })
            .on_cancel(move |_, cx| {
                let _ = close.update(cx, |ws, cx| {
                    ws.switcher = None;
                    cx.notify();
                });
            });
        div()
            .id("switcher-backdrop")
            .absolute()
            .inset_0()
            // Modal: clicks never reach the window behind; one beside the palette closes it.
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _, _, cx| {
                ws.switcher = None;
                cx.notify();
            }))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(96.))
            .bg(gpui::black().opacity(0.12))
            .child(
                div()
                    .w(px(620.))
                    .h_auto()
                    .rounded(px(14.))
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .overflow_hidden()
                    // A click on the palette itself stays there.
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(palette),
            )
            .into_any_element()
    }

    // ---- Rendering -----------------------------------------------------------------------------------------------

    fn status_color(status: Status) -> Hsla {
        match status {
            Status::NeedsApproval | Status::NeedsReply => rgb(0xff9500).into(),
            Status::Running | Status::Starting => rgb(0x34c759).into(),
            Status::Idle => rgb(0x8e8e93).into(),
            Status::Exited => rgb(0xc7c7cc).into(),
        }
    }

    fn section_label(label: &str, cx: &App) -> AnyElement {
        div()
            .px(px(10.))
            .pt(px(14.))
            .pb(px(4.))
            .text_size(px(11.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .child(label.to_string())
            .into_any_element()
    }

    fn project_row(&self, p: &Project, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let open_agent = self.active.and_then(|a| self.tabs.get(a)).map(|t| t.agent.clone());
        let selected = open_agent.as_ref().is_some_and(|a| p.conversations.iter().any(|c| &c.agent == a));
        let theme = cx.theme().clone();
        // The open conversation's row carries the fill; its project (listed perhaps under Frequent and All Projects
        // both) is only marked by green text, so one selection shows as one filled row.
        let (bg, fg, icon_color) = if selected {
            (gpui::transparent_black(), theme.primary, theme.primary)
        } else {
            (gpui::transparent_black(), theme.sidebar_foreground, theme.primary)
        };
        let hover_theme = theme.clone();
        let waiting = p.waiting();
        let this = cx.entity().downgrade();
        let project = p.clone();
        let header = h_flex()
            .id(SharedString::from(format!("project-{key}")))
            .h(px(30.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(7.))
            .bg(bg)
            .text_color(fg)
            .hover(move |s| s.bg(hover_bg(&hover_theme)))
            .child(Icon::new(IconName::Folder).size(px(15.)).text_color(icon_color))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(if selected { gpui::FontWeight::SEMIBOLD } else { gpui::FontWeight::NORMAL })
                    .child(p.name.clone()),
            )
            .when(p.starred, |row| row.child(Icon::new(IconName::Star).size(px(12.)).text_color(rgb(0xe3b341))))
            .when(waiting > 0, |row| {
                row.child(
                    div()
                        .px(px(6.))
                        .h(px(18.))
                        .rounded(px(9.))
                        .bg(rgb(0xff9500))
                        .text_color(rgb(0xffffff))
                        .text_size(px(11.))
                        .flex()
                        .items_center()
                        .child(waiting.to_string()),
                )
            })
            .when_some(model::working_conversation(&p.conversations, open_agent.as_deref()).cloned(), |row, conv| {
                // A click opens the conversation at work there, even if its tab was closed or another tab is in front.
                row.on_click(cx.listener(move |ws, _, window, cx| ws.open(&conv, window, cx)))
            })
            .context_menu(move |menu, _window, menu_cx| {
                let (this, project) = (this.clone(), project.clone());
                let star = {
                    let (this, path, starred) = (this.clone(), project.path.clone(), project.starred);
                    PopupMenuItem::new(if starred { "Unstar" } else { "Star" }).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |ws, cx| ws.set_starred(&path, !starred, cx));
                    })
                };
                let rename = {
                    let (this, project) = (this.clone(), project.clone());
                    PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
                        let _ = this.update(cx, |ws, cx| ws.rename_project(&project, window, cx));
                    })
                };
                let reveal = {
                    let path = project.path.clone();
                    PopupMenuItem::new(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" })
                        .on_click(move |_, _, _| {
                            let _ = bca::platform::reveal(&path);
                        })
                };
                let copy = {
                    let path = project.path.clone();
                    PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
                    })
                };
                let remove = suspend::remove_project_item(this.clone(), &project);
                let new_task = {
                    let (this, path) = (this.clone(), project.path.clone());
                    PopupMenuItem::new("New Task Here").on_click(move |_, window, cx| {
                        let _ = this.update(cx, |ws, cx| ws.open_new_task(Some(path.clone()), window, cx));
                    })
                };
                let isolated_default = {
                    let (this, path) = (this.clone(), project.path.clone());
                    let on = this.upgrade().is_some_and(|ws| ws.read(menu_cx).core.project_sandbox(&path) == bca::sandbox::Sandbox::Isolated);
                    PopupMenuItem::new("Run New Tasks Isolated (Docker)").checked(on).on_click(move |_, _, cx| {
                        let next = if on { bca::sandbox::Sandbox::Host } else { bca::sandbox::Sandbox::Isolated };
                        let _ = this.update(cx, |ws, cx| {
                            if let Err(e) = ws.core.project_set_sandbox(&path, next) {
                                ws.error = Some(e.into());
                            }
                            cx.notify();
                        });
                    })
                };
                menu.item(new_task).item(isolated_default).item(PopupMenuItem::separator()).item(star).item(rename).item(PopupMenuItem::separator()).item(reveal).item(copy).item(PopupMenuItem::separator()).item(remove)
            });

        let mut col = v_flex().gap(px(1.)).child(header);
        for (ci, conv) in p.conversations.iter().enumerate() {
            let conv = conv.clone();
            let active = open_agent.as_deref() == Some(conv.agent.as_str());
            let (branch, ci_dot) = self.branch_line(&conv.agent, active, cx);
            let (this, menu_conv) = (cx.entity().downgrade(), conv.clone());
            let (git, gh_problem) = (self.git.agents.get(&conv.agent).cloned(), self.git.gh_problem.clone());
            col = col.child(
                h_flex()
                    .id(SharedString::from(format!("conv-{key}-{ci}")))
                    .ml(px(24.))
                    .min_h(px(28.))
                    .py(px(3.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .when(active, |r| r.bg(selected_bg(&theme)).text_color(selected_fg(&theme)))
                    .hover({
                        let theme = theme.clone();
                        move |s| if active { s } else { s.bg(hover_bg(&theme)) }
                    })
                    .child(div().size(px(7.)).rounded_full().bg(Self::status_color(conv.status)))
                    .child(crate::agentcards::mark(&conv.kind_id, &conv.kind, 14., cx))
                    .child(v_flex().flex_1().min_w_0().child(div().truncate().child(conv.title.clone())).children(branch))
                    .children(ci_dot)
                    .when(conv.isolated, |r| {
                        // Isolated: it runs in a Docker container that sees only its own clone.
                        r.child(crate::page::icon("container").size(px(12.)).text_color(theme.muted_foreground))
                    })
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(if conv.suspended { "Suspended".into() } else { conv.kind.clone() }))
                    .when(conv.suspended && !active, |r| r.opacity(0.55))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open(&conv, window, cx)))
                    .context_menu(move |menu, _window, _cx| {
                        let menu = suspend::task_menu(menu, this.clone(), &menu_conv).separator();
                        branches::menu(menu, this.clone(), &menu_conv, git.as_ref(), gh_problem.as_deref())
                    }),
            );
        }
        col.into_any_element()
    }

    /// The app's own pages, above the projects.
    fn nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = self.active.and_then(|a| self.tabs.get(a)).map(|t| t.agent.clone());
        let mut col = v_flex().px(px(8.)).pb(px(4.)).gap(px(1.));
        for kind in [PageKind::Progress, PageKind::Goals, PageKind::Leads, PageKind::Bots, PageKind::Automations, PageKind::Remote, PageKind::Machines, PageKind::Memory, PageKind::Mcp, PageKind::Sources] {
            let on = current.as_deref() == Some(kind.key());
            col = col.child(
                h_flex()
                    .id(kind.key())
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .when(on, |r| r.bg(selected_bg(&theme)).text_color(selected_fg(&theme)))
                    .hover({
                        let theme = theme.clone();
                        move |s| if on { s } else { s.bg(hover_bg(&theme)) }
                    })
                    .child(crate::page::icon(kind.icon()).size(px(15.)).text_color(if on { selected_fg(&theme) } else { theme.primary }))
                    .child(div().flex_1().truncate().child(kind.title()))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open_page(kind, window, cx))),
            );
        }
        col
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut list = v_flex().id("projects").flex_1().overflow_y_scroll().px(px(8.)).gap(px(1.));
        if self.sections.is_empty() {
            list = list.child(
                div().p(px(12.)).text_color(theme.muted_foreground).child("No projects yet. Start a task to add one."),
            );
            list = list.child(
                div()
                    .id("find-projects")
                    .px(px(12.))
                    .text_color(theme.primary)
                    .child("Find Projects…")
                    .on_click(cx.listener(|ws, _, window, cx| ws.open_page(PageKind::FindProjects, window, cx))),
            );
        }
        if let Some(waiting) = self.waiting_section(cx) {
            list = list.child(waiting);
        }
        for (si, section) in self.sections.iter().enumerate() {
            list = list.child(Self::section_label(section.label, cx));
            for (pi, p) in section.projects.iter().enumerate() {
                list = list.child(self.project_row(p, &format!("{si}-{pi}"), cx));
            }
        }
        list = list.children(self.machine_sections(cx));
        list = list.child(
            h_flex()
                .id("quick-task")
                .mt(px(6.))
                .px(px(12.))
                .py(px(5.))
                .gap(px(6.))
                .rounded(px(6.))
                .text_color(theme.muted_foreground)
                .hover(|s| s.bg(theme.list_hover))
                .child(Icon::new(IconName::Plus).size(px(13.)))
                .child("Quick Task")
                .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("A task in a new, empty folder of its own").build(window, cx))
                .on_click(cx.listener(|ws, _, window, cx| ws.quick_task(window, cx))),
        );
        let search_hint = if cfg!(target_os = "macos") { "Search  ⌘P" } else { "Search  Ctrl+Shift+P" };
        v_flex()
            .w(px(272.))
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .h(px(44.))
                    .px(px(16.))
                    .child(div().flex_1().font_weight(gpui::FontWeight::SEMIBOLD).child("BC Agents"))
                    .child(
                        div()
                            .id("new-goal")
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| s.bg(theme.list_hover))
                            .child(crate::page::icon("goal").size(px(15.)))
                            .on_click(cx.listener(|ws, _, window, cx| ws.open_new_goal(window, cx))),
                    )
                    .child(
                        div()
                            .id("new-task")
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| s.bg(theme.list_hover))
                            .child(Icon::new(IconName::Plus).size(px(15.)))
                            .on_click(cx.listener(|ws, _, window, cx| ws.open_new_task(None, window, cx))),
                    ),
            )
            .child(
                div().px(px(12.)).pb(px(8.)).child(
                    h_flex()
                        .id("search")
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(7.))
                        .bg(theme.foreground.opacity(0.055))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::Search).size(px(13.)))
                        .child(search_hint)
                        .on_click(cx.listener(|ws, _, window, cx| ws.toggle_switcher(&ToggleSwitcher, window, cx))),
                ),
            )
            .child(self.nav(cx))
            .child(list)
            .child(
                h_flex()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(gpui::img(crate::assets::BMLABS_LOGO).h(px(18.)))
                    .child(div().flex_1())
                    .child(self.settings_button(cx)),
            )
    }

    fn set_appearance(&mut self, appearance: crate::settings::Appearance, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = crate::settings::apply_appearance(&self.core.cfg.home, appearance, window, cx) {
            self.error = Some(e.into());
        }
        cx.notify();
    }

    fn set_permissions(&mut self, mode: bca::launch::Permissions, cx: &mut Context<Self>) {
        if let Err(e) = self.core.permissions_set(mode) {
            self.error = Some(e.into());
        }
        cx.notify();
    }

    fn settings_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::settings::Appearance;
        use bca::launch::Permissions;
        use gpui_component::Sizable;
        use gpui_component::button::ButtonVariants;
        use gpui_component::menu::DropdownMenu;
        let appearance = crate::settings::load(&self.core.cfg.home).appearance;
        let bypass = self.core.permissions_get() == Permissions::Bypass;
        let this = cx.entity().downgrade();
        gpui_component::button::Button::new("settings")
            .ghost()
            .xsmall()
            .icon(Icon::empty().path("icons/settings.svg"))
            .tooltip("Settings")
            .dropdown_menu_with_anchor(gpui::Anchor::BottomRight, move |menu, _, _| {
                let look = |label: &str, a: Appearance| {
                    let this = this.clone();
                    let mark = if appearance == a { "✓ " } else { "   " };
                    PopupMenuItem::new(format!("{mark}{label}")).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |ws, cx| ws.set_appearance(a, window, cx));
                    })
                };
                let perm = |label: &str, p: Permissions, on: bool| {
                    let this = this.clone();
                    let mark = if on { "✓ " } else { "   " };
                    PopupMenuItem::new(format!("{mark}{label}")).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |ws, cx| ws.set_permissions(p, cx));
                    })
                };
                let settings = {
                    let this = this.clone();
                    PopupMenuItem::new("Settings…").on_click(move |_, window, cx| {
                        let _ = this.update(cx, |ws, cx| ws.open_page(PageKind::Settings, window, cx));
                    })
                };
                let checklist = {
                    let this = this.clone();
                    PopupMenuItem::new("Setup Checklist…").on_click(move |_, window, cx| {
                        let _ = this.update(cx, |ws, cx| ws.open_page(PageKind::Checklist, window, cx));
                    })
                };
                menu.item(settings)
                    .item(checklist)
                    .item(PopupMenuItem::separator())
                    .item(PopupMenuItem::label("Appearance"))
                    .item(look("Light", Appearance::Light))
                    .item(look("Dark", Appearance::Dark))
                    .item(PopupMenuItem::separator())
                    .item(PopupMenuItem::label("New agents may"))
                    .item(perm("Ask as each agent decides", Permissions::Own, !bypass))
                    .item(perm("Act without confirmation", Permissions::Bypass, bypass))
                    .item(PopupMenuItem::separator())
                    .item(PopupMenuItem::label(format!("BC Agents {}", env!("CARGO_PKG_VERSION"))))
                    .item({
                        let this = this.clone();
                        PopupMenuItem::new("Check for Updates…").on_click(move |_, _, cx| {
                            let _ = this.update(cx, |ws, cx| ws.updater.update(cx, |u, cx| u.check_now(cx)));
                        })
                    })
            })
    }

    /// Runs a checklist action (install / sign in) in a visible terminal tab and opens it.
    fn run_setup(&mut self, kind: String, action: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let label = if action == "install" { format!("Install {kind}") } else { format!("Sign in to {kind}") };
        match self.core.setup_run(&kind, action, None, &label) {
            Ok(changed) => {
                self.sections = model::build(&self.core);
                if let Some(agent) = changed.agent {
                    self.open_agent(&agent, window, cx);
                }
            }
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    fn get_started(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut rows = v_flex().gap(px(2.));
        let shown: Vec<&bca::clis::Found> = self.clis.iter().filter(|a| !a.extra || a.path.is_some()).collect();
        for (i, a) in shown.iter().enumerate() {
            let installed = a.path.is_some();
            let (state, color) = match (installed, a.signed_in) {
                (false, _) => ("Not installed", theme.muted_foreground),
                (true, Some(false)) => ("Installed · not signed in", rgb(0xc93400).into()),
                (true, _) => ("Ready", theme.primary),
            };
            let kind = a.kind.clone();
            let action: Option<(&'static str, &'static str)> = match (installed, a.signed_in) {
                (false, _) if a.install_command.is_some() => Some(("Install", "install")),
                (true, Some(false)) => Some(("Sign In", "login")),
                _ => None,
            };
            rows = rows.child(
                h_flex()
                    .h(px(40.))
                    .px(px(12.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .when(i % 2 == 0, |r| r.bg(theme.muted))
                    .child(crate::agentcards::mark(&a.kind, &a.name, 18., cx))
                    .child(div().w(px(150.)).font_weight(gpui::FontWeight::MEDIUM).child(a.name.clone()))
                    .child(div().flex_1().text_color(color).child(state))
                    .when_some(action, |r, (label, action)| {
                        r.child(
                            div()
                                .id(("setup", i))
                                .px(px(12.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .bg(theme.primary)
                                .text_color(theme.primary_foreground)
                                .child(label)
                                .on_click(cx.listener(move |ws, _, window, cx| ws.run_setup(kind.clone(), action, window, cx))),
                        )
                    }),
            );
        }
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .w(px(520.))
                    .gap(px(14.))
                    .child(div().text_size(px(20.)).font_weight(gpui::FontWeight::SEMIBOLD).child("Get Started"))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("Pick a conversation in the sidebar, or start a task with the + button. Agents found on this computer:"),
                    )
                    .child(rows)
                    .child(h_flex().child(crate::page::button(
                        "open-checklist",
                        "Setup Checklist…",
                        crate::page::Look::Plain,
                        true,
                        cx,
                        cx.listener(|ws, _, window, cx| ws.open_page(PageKind::Checklist, window, cx)),
                    ))),
            )
            .into_any_element()
    }

    fn main_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut tabs = h_flex().h(px(40.)).px(px(12.)).gap(px(4.)).border_b_1().border_color(theme.border).bg(theme.tab_bar);
        for (i, t) in self.tabs.iter().enumerate() {
            let active = self.active == Some(i);
            let page = t.is_page();
            tabs = tabs.child(
                h_flex()
                    .id(("tab", i))
                    .h(px(28.))
                    .pl(px(12.))
                    .pr(px(if page { 6. } else { 12. }))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .when(active, |s| s.bg(theme.tab_active).shadow_sm())
                    .text_color(if active { theme.tab_active_foreground } else { theme.tab_foreground })
                    .when(t.exited, |s| s.opacity(0.55))
                    .child(t.title.clone())
                    .when(page, |s| {
                        s.child(
                            div()
                                .id(("close-tab", i))
                                .size(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .hover(|s| s.bg(theme.list_hover))
                                .child(crate::page::icon("x").size(px(11.)))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    cx.stop_propagation();
                                    ws.close_tab(i, cx);
                                })),
                        )
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.active = Some(i);
                        cx.notify();
                    })),
            );
        }
        if let Some(tab) = self.active.and_then(|i| self.tabs.get(i)).filter(|t| Self::has_changes(t)) {
            let (agent, on) = (tab.agent.clone(), tab.show_changes);
            let shortcut = if cfg!(target_os = "macos") { "⌘D" } else { "Ctrl+Shift+D" };
            let segment = |id: &'static str, label: &'static str, selected: bool, cx: &mut Context<Self>| {
                let agent = agent.clone();
                div()
                    .id(id)
                    .px(px(10.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .when(selected, |s| s.bg(theme.tab_active).shadow_sm().text_color(theme.tab_active_foreground))
                    .when(!selected, |s| s.text_color(theme.tab_foreground))
                    .child(label)
                    .on_click(cx.listener(move |ws, _, window, cx| ws.show_changes(&agent, label == "Changes", window, cx)))
            };
            tabs = tabs.child(div().flex_1()).child(
                h_flex()
                    .id("terminal-or-changes")
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(7.))
                    .bg(theme.foreground.opacity(0.06))
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(format!("Terminal or Changes ({shortcut})")).build(window, cx))
                    .child(segment("show-terminal", "Terminal", !on, cx))
                    .child(segment("show-changes", "Changes", on, cx)),
            );
        }
        let body: AnyElement = match self.active.and_then(|i| self.tabs.get(i)) {
            Some(OpenTab { changes: Some(changes), show_changes: true, .. }) => div().flex_1().min_h_0().child(changes.clone()).into_any_element(),
            Some(OpenTab { view: TabView::Terminal(view), .. }) => {
                crate::menu::terminal_edit(div().flex_1().m(px(10.)).rounded(px(10.)).overflow_hidden(), view).child(view.clone()).into_any_element()
            }
            Some(OpenTab { view: TabView::Page(view), .. }) => div().flex_1().min_h_0().child(view.clone()).into_any_element(),
            None => self.get_started(cx),
        };
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(theme.background)
            .child(tabs)
            .when_some(self.error.clone(), |c, e| c.child(div().px(px(16.)).py(px(8.)).text_color(rgb(0xc2410c)).child(e)))
            .when_some(self.notice.clone().filter(|_| self.error.is_none()), |c, n| {
                c.child(
                    div()
                        .id("notice")
                        .px(px(16.))
                        .py(px(8.))
                        .text_color(theme.muted_foreground)
                        .child(n)
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.notice = None;
                            cx.notify();
                        })),
                )
            })
            .child(body)
            .child(self.status_bar(cx))
    }

    fn set_power(&mut self, mode: bca_app_core::power::Mode, cx: &mut Context<Self>) {
        match self.core.power_set(mode) {
            Ok(status) => self.power = Some(status),
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    fn set_power_timer(&mut self, minutes: Option<u32>, cx: &mut Context<Self>) {
        match self.core.power_timer(minutes) {
            Ok(status) => self.power = Some(status),
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use bca_app_core::power::Mode;
        use gpui_component::Sizable;
        use gpui_component::button::ButtonVariants;
        use gpui_component::menu::DropdownMenu;
        let theme = cx.theme().clone();
        let now = bca::agent::now_secs();
        let (left, middle) = crate::statusbar::parts(&self.limits, self.resources.as_ref(), now, cx);
        let awake = self.power.as_ref().is_some_and(|p| p.mode != Mode::Off);
        let label = self.power.as_ref().map(crate::statusbar::power_label).unwrap_or_else(|| "Sleep normally".into());
        let this = cx.entity().downgrade();
        let cup = gpui_component::button::Button::new("keep-awake")
            .ghost()
            .xsmall()
            .icon(Icon::empty().path(if awake { "icons/coffee.svg" } else { "icons/moon.svg" }))
            .tooltip(label)
            .dropdown_menu_with_anchor(gpui::Anchor::BottomRight, move |menu, _, _| {
                let item = |label: &str, mode: Mode| {
                    let this = this.clone();
                    PopupMenuItem::new(label.to_string()).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |ws, cx| ws.set_power(mode, cx));
                    })
                };
                let timer = |label: &str, minutes: Option<u32>| {
                    let this = this.clone();
                    PopupMenuItem::new(label.to_string()).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |ws, cx| ws.set_power_timer(minutes, cx));
                    })
                };
                menu.item(item("Sleep Normally", Mode::Off))
                    .item(item("Keep Computer Awake", Mode::System))
                    .item(item("Keep Display On", Mode::Display))
                    .item(PopupMenuItem::separator())
                    .item(timer("For 30 Minutes", Some(30)))
                    .item(timer("For 1 Hour", Some(60)))
                    .item(timer("For 2 Hours", Some(120)))
                    .item(timer("For 4 Hours", Some(240)))
                    .item(timer("For 8 Hours", Some(480)))
                    .item(timer("Indefinitely", None))
                    .when(cfg!(any(target_os = "macos", windows)), |menu| {
                        let this = this.clone();
                        menu.item(PopupMenuItem::separator()).item(PopupMenuItem::new("Run with the Lid Closed…").on_click(move |_, window, cx| {
                            let _ = this.update(cx, |ws, cx| ws.open_page(PageKind::Settings, window, cx));
                        }))
                    })
            });
        h_flex()
            .h(px(28.))
            .px(px(14.))
            .gap(px(16.))
            .flex_none()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .child(left)
            .child(div().flex_1())
            .child(self.updater.clone())
            .child(middle)
            .child(cup)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(agent) = self.pending_jump.take() {
            self.open_agent(&agent, window, cx);
        }
        crate::freememory::report_on_screen(self.active.and_then(|i| self.tabs.get(i)).filter(|t| !t.is_page()).map(|t| t.agent.as_str()));
        let theme = cx.theme().clone();
        let overlay = self.switcher.clone().map(|state| self.switcher_overlay(&state, cx));
        v_flex()
            .relative()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::toggle_switcher))
            .on_action(cx.listener(Self::new_task))
            .on_action(cx.listener(|ws, _: &NewGoal, window, cx| ws.open_new_goal(window, cx)))
            .on_action(cx.listener(|ws, _: &StartLead, window, cx| ws.open_start_lead(window, cx)))
            .on_action(cx.listener(Self::jump_waiting))
            .on_action(cx.listener(Self::preview_file))
            .on_action(cx.listener(Self::toggle_changes))
            // The menu's actions that act on the workspace are handled here, where the window is at hand: a
            // shortcut dispatches them while the window is being updated, so the app-wide handlers in menu.rs
            // could not reach it then (they still serve the menu bar when no window has focus).
            .on_action(cx.listener(|ws, _: &crate::menu::CloseTab, _, cx| ws.close_active_tab(cx)))
            .on_action(cx.listener(|ws, _: &crate::menu::AddAgent, window, cx| ws.add_agent_here(window, cx)))
            .on_action(cx.listener(|ws, _: &crate::menu::OpenSettings, window, cx| ws.open_page(PageKind::Settings, window, cx)))
            .on_action(cx.listener(|ws, _: &crate::menu::SetupChecklist, window, cx| ws.open_page(PageKind::Checklist, window, cx)))
            .on_action(cx.listener(|ws, _: &crate::menu::FindProjects, window, cx| ws.open_page(PageKind::FindProjects, window, cx)))
            .on_action(cx.listener(|ws, _: &crate::freememory::FreeMemory, window, cx| ws.open_page(PageKind::FreeMemory, window, cx)))
            .on_action(cx.listener(|ws, _: &crate::menu::CheckForUpdates, _, cx| ws.check_for_updates(cx)))
            .size_full()
            .font_family(theme.font_family.clone())
            .text_size(px(13.))
            .text_color(theme.foreground)
            .when(cfg!(target_os = "macos"), |root| root.child(title_bar(cx)))
            .child(h_flex().flex_1().min_h_0().w_full().child(self.sidebar(cx)).child(self.main_area(cx)))
            .children(overlay)
            .children(self.new_task.clone())
            .children(self.new_goal.clone())
            .children(self.start_lead.clone())
    }
}

/// Whether the theme is dark, from its background.
fn is_dark(theme: &gpui_component::theme::ThemeColor) -> bool {
    theme.background.l < 0.5
}

/// A selected sidebar row, kept while the mouse is over it: a deeper green than the brand green in light mode; in
/// dark mode a green tint, since a solid green block glares on a dark sidebar.
fn selected_bg(theme: &gpui_component::theme::ThemeColor) -> gpui::Hsla {
    if is_dark(theme) { theme.primary.opacity(0.3) } else { theme.primary_active }
}

/// The text on a selected sidebar row: light on the solid green, the normal text on the dark mode tint.
fn selected_fg(theme: &gpui_component::theme::ThemeColor) -> gpui::Hsla {
    if is_dark(theme) { theme.foreground } else { theme.primary_foreground }
}

/// An unselected sidebar row under the mouse: a light green.
fn hover_bg(theme: &gpui_component::theme::ThemeColor) -> gpui::Hsla {
    theme.primary.opacity(if is_dark(theme) { 0.12 } else { 0.14 })
}

/// The macOS title bar strip (see `window_options` in main.rs): the traffic lights on the left, the window title in
/// the middle. Dragging it moves the window; a double click zooms or minimizes it, as the system setting says.
fn title_bar(cx: &App) -> impl IntoElement {
    gpui_component::TitleBar::new().child(
        div()
            .flex_1()
            .flex()
            .justify_center()
            .text_size(px(13.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .child(crate::WINDOW_TITLE),
    )
}

/// Makes `<dir>/quick-<YYYY-MM-DD>-<HHMM>` (with `-2`, `-3`… when taken) and returns its path.
fn quick_folder(dir: &std::path::Path, now: i64) -> Result<String, String> {
    let c = bca::automation::schedule::local(now);
    let base = format!("quick-{}-{:02}{:02}", c.date(), c.hour, c.minute);
    let mut path = dir.join(&base);
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base}-{n}"));
        n += 1;
    }
    std::fs::create_dir_all(&path).map_err(|e| format!("Could not make {}: {e}", path.display()))?;
    Ok(path.to_string_lossy().into_owned())
}

/// Whether `agent`'s session still answers: a row shown as Exited by a poll that missed it is not gone, and must
/// never be removed (that would end a running conversation).
fn still_running(agent: &str) -> bool {
    let tmux = bca::tmux::Tmux::from_env();
    bca::agent::load(agent)
        .ok()
        .flatten()
        .and_then(|record| record.pane_id)
        .is_some_and(|pane| tmux.run(["display-message", "-p", "-t", pane.as_str(), "#{pane_dead}"]).is_ok_and(|dead| dead.trim() != "1"))
}
