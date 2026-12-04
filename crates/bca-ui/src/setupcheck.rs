//! The Setup Checklist (the Tauri app's `setupcheck.ts`, docs/ONBOARDING.md phases 6 and 8): what this computer
//! still needs before a first agent, one row each with one action. tmux (shipped inside BC Agents.app, so normally
//! just ready), BC Agents' own Node.js, browser use, Computer Use and notifications, then a card per agent CLI
//! (`agentcards`, file checks only on the PATH) with Install or Sign In. Install, Sign In and the browser setup type
//! their command into a terminal tab (`bca_app_core::setup`), so the person sees it run and can answer it. Nothing
//! runs without a click. Reached from the BC Agents menu, the gear menu, the switcher and the empty page; the
//! first-run guide shows the agent cards too.

use crate::page::{self, Look, PageEvent};
use bca::clis::Found;
use bca_app_core::AppCore;
use bca_app_core::clis::Report;
use bca_app_core::setup::Extras;
use gpui::{
    AnyElement, Context, EventEmitter, Hsla, IntoElement, ParentElement, PromptLevel, Render, SharedString, Styled, Window,
    div, prelude::*, px, rgb,
};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;
use std::time::Duration;

const TMUX_URL: &str = "https://github.com/tmux/tmux/wiki/Installing";
const NODE_URL: &str = "https://nodejs.org/en/download";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Missing,
    Note,
    Info,
}

/// What a row's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    Install,
    Login,
    Browser,
    /// Installs the Computer Use helper BC Agents carries and opens its permission window.
    Computer,
    /// Opens the installed helper's permission window.
    Allow,
    Notifications,
    Node,
    NodeUpdate,
    NodeRemove,
    /// Builds the agent image for Isolated mode (`docker build`, in the background).
    BuildImage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub what: Do,
    /// The agent it is for (`claude`…); empty for the others.
    pub kind: String,
    pub name: String,
}

impl Action {
    fn new(what: Do, kind: &str, name: &str) -> Self {
        Action { what, kind: kind.into(), name: name.into() }
    }

    fn other(what: Do) -> Self {
        Action::new(what, "", "")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub state: State,
    pub detail: String,
    pub action: Option<Action>,
    /// A second button (Remove beside Update).
    pub also: Option<Action>,
    /// A command to copy, where BC Agents cannot run it (tmux in a build that does not carry it).
    pub command: Option<String>,
    pub url: Option<String>,
}

impl Item {
    fn new(label: &str, state: State, detail: impl Into<String>) -> Self {
        Item { label: label.into(), state, detail: detail.into(), action: None, also: None, command: None, url: None }
    }

    fn with(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    fn link(mut self, url: &str) -> Self {
        self.url = Some(url.into()).filter(|u: &String| !u.is_empty());
        self
    }
}

fn agents_of(report: &Report) -> impl Iterator<Item = &Found> {
    report.agents.iter().filter(|a| a.kind != "terminal")
}

/// Ready for a first agent: tmux and at least one agent CLI. Sign-in does not count: each agent offers it when it
/// starts. Before the first detection answers nothing is known, so nothing is flagged.
pub fn ready(report: Option<&Report>) -> bool {
    report.is_none_or(|r| r.tmux.is_some() && agents_of(r).any(|a| a.path.is_some()))
}

/// Its one-line installer needs npm, which comes with Node.
fn needs_node(agent: &Found) -> bool {
    let command = agent.install_command.as_deref().unwrap_or("").trim_start();
    command.starts_with("npm ") || command.starts_with("npx ")
}

/// BC Agents can run its installer here: it has one, and npm is there when it needs npm, or BC Agents can download
/// its own Node first.
fn can_install(report: &Report, agent: &Found) -> bool {
    agent.install_command.is_some() && !(needs_node(agent) && report.npm.is_none() && !report.node.supported)
}

/// An agent that is not installed: Install when BC Agents can run its installer here, else its install page (and
/// "Needs Node.js" when only npm is missing).
fn missing_item(report: &Report, agent: &Found) -> Item {
    if can_install(report, agent) {
        return Item::new(&agent.name, State::Missing, "Not installed").with(Action::new(Do::Install, &agent.kind, &agent.name));
    }
    let detail = if agent.install_command.is_some() { "Needs Node.js" } else { "Not installed" };
    Item::new(&agent.name, State::Missing, detail).link(&agent.install_url)
}

/// An agent's state and its one action: Install, Sign In, or none when ready.
pub fn agent_item(report: &Report, agent: &Found) -> Item {
    match (&agent.path, agent.signed_in) {
        (None, _) => missing_item(report, agent),
        (Some(_), Some(false)) => {
            Item::new(&agent.name, State::Note, "Sign-in needed").with(Action::new(Do::Login, &agent.kind, &agent.name))
        }
        (Some(_), Some(true)) => Item::new(&agent.name, State::Ready, "Installed, signed in"),
        (Some(_), None) => Item::new(&agent.name, State::Ready, "Installed"),
    }
}

/// The agents shown as cards: every built-in one, and the extra plain agents and the user's own once found.
pub fn shown_agents(report: &Report) -> impl Iterator<Item = &Found> {
    agents_of(report).filter(|a| a.path.is_some() || !a.extra)
}

/// BC Agents' own Node.js: once installed, its version with Update and Remove; with no Node at all, Install. Nothing
/// where BC Agents cannot download Node, or the person's own Node is there and BC Agents' is not.
pub fn node_item(report: &Report) -> Option<Item> {
    let node = &report.node;
    if !node.supported {
        return None;
    }
    if let Some(version) = &node.version {
        let dir = node.dir.to_string_lossy();
        let own_first = report.npm.as_ref().is_some_and(|npm| !dir.is_empty() && !npm.starts_with(dir.as_ref()));
        let detail = if own_first {
            format!("{version}, BC Agents' own; your own Node comes first")
        } else {
            format!("{version}, BC Agents' own")
        };
        let mut item = Item::new("Node.js", State::Ready, detail).with(Action::other(Do::NodeUpdate));
        item.also = Some(Action::other(Do::NodeRemove));
        return Some(item);
    }
    if report.npm.is_some() {
        return None;
    }
    let detail = "Not installed; BC Agents downloads it when an npm-based agent needs it";
    Some(Item::new("Node.js", State::Info, detail).with(Action::other(Do::Node)).link(NODE_URL))
}

fn tmux_item(report: &Report) -> Item {
    if report.tmux.is_some() {
        return Item::new("tmux", State::Ready, if report.tmux_bundled { "Built in" } else { "Installed" });
    }
    let mut item = Item::new("tmux", State::Missing, "Required. Run in Terminal:").link(TMUX_URL);
    item.command = Some("brew install tmux".into());
    item
}

/// Browser use, Computer Use and notifications; `None` extras while they are being checked. A macOS build without
/// the Computer Use helper has no Computer Use row (on Windows it is built in and reports ready).
pub fn extra_items(report: &Report, extras: Option<&Extras>) -> Vec<Item> {
    let mut browser = Item::new("Browser use", State::Info, "Checking…");
    let mut computer = Some(Item::new("Computer use", State::Info, "Checking…"));
    if let Some(extras) = extras {
        browser = if extras.browser {
            Item::new("Browser use", State::Ready, "Ready")
        } else if report.npm.is_some() || report.node.supported {
            Item::new("Browser use", State::Note, "Not set up").with(Action::other(Do::Browser))
        } else {
            Item::new("Browser use", State::Note, "Needs Node.js").link(NODE_URL)
        };
        computer = match extras.computer.as_str() {
            "ready" => Some(Item::new("Computer use", State::Ready, "Ready")),
            "permissions" => Some(Item::new("Computer use", State::Note, "Needs permission").with(Action::other(Do::Allow))),
            "install" => Some(Item::new("Computer use", State::Note, "Not set up").with(Action::other(Do::Computer))),
            _ => None,
        };
    }
    let notifications = Item::new("Notifications", State::Info, "When in background").with(Action::other(Do::Notifications));
    [Some(browser), computer, Some(notifications)].into_iter().flatten().collect()
}

/// The rows beside the agent cards: tmux, Node.js, then browser use, Computer Use and notifications.
pub fn checks(report: &Report, extras: Option<&Extras>) -> Vec<Item> {
    let mut items = vec![tmux_item(report)];
    items.extend(node_item(report));
    items.extend(extra_items(report, extras));
    items
}

const DOCKER_URL: &str = "https://docs.docker.com/get-started/get-docker/";

/// Isolated mode's rows: Docker (installed, running, rootless) and the agent image with Build. `None` status while
/// Docker is being asked.
pub fn isolation_items(status: Option<&bca_app_core::isolation::Status>, build: &bca_app_core::isolation::Build) -> Vec<Item> {
    let Some(status) = status else {
        return vec![Item::new("Docker", State::Info, "Checking…"), Item::new("Agent image", State::Info, "Checking…")];
    };
    let docker = &status.docker;
    let docker_item = match &docker.problem {
        Some(problem) if !docker.installed => Item::new("Docker", State::Info, problem.clone()).link(DOCKER_URL),
        Some(problem) => Item::new("Docker", State::Note, problem.clone()),
        // Rootful Docker on Linux works, but a breakout would be root on the host.
        None if !docker.vm && !docker.rootless => Item::new("Docker", State::Note, docker.summary()),
        None => Item::new("Docker", State::Ready, docker.summary()),
    };
    let image = if build.running {
        Item::new("Agent image", State::Info, format!("Building: {}", build.line))
    } else if let Some(size) = status.built {
        Item::new("Agent image", State::Ready, format!("{} built ({} MB)", status.image, size / 1_000_000))
    } else if !docker.running {
        Item::new("Agent image", State::Info, "Needs Docker running")
    } else {
        let detail = match &build.done {
            Some(Err(e)) => format!("The last build failed: {}", e.lines().next().unwrap_or_default()),
            _ => format!("{} is not built yet (a few minutes, once)", status.image),
        };
        Item::new("Agent image", State::Note, detail).with(Action::other(Do::BuildImage))
    };
    vec![docker_item, image]
}

pub fn action_text(what: Do) -> &'static str {
    match what {
        Do::Install | Do::Node => "Install",
        Do::NodeUpdate => "Update",
        Do::NodeRemove => "Remove…",
        Do::Login => "Sign In",
        Do::Allow => "Allow",
        Do::Browser | Do::Computer => "Set Up",
        Do::Notifications => "Settings…",
        Do::BuildImage => "Build",
    }
}

/// The name of the terminal tab (and, with no task yet, the task) a terminal action opens.
pub fn tab_label(action: &Action) -> String {
    match action.what {
        Do::Install => format!("Install {}", action.name),
        Do::Login => format!("Sign in to {}", action.name),
        Do::Node => "Install Node.js".into(),
        Do::NodeUpdate => "Update Node.js".into(),
        _ => "Browser Setup".into(),
    }
}

/// The `setup_run` action of a terminal action; `None` for the others.
fn terminal_action(what: Do) -> Option<&'static str> {
    match what {
        Do::Install => Some("install"),
        Do::Login => Some("login"),
        Do::Browser => Some("browser"),
        Do::Node => Some("node"),
        Do::NodeUpdate => Some("node-update"),
        _ => None,
    }
}

/// Runs `action` off the UI thread. A terminal action's tab opens in the workspace (`PageEvent::OpenAgent`);
/// failures go to its error line. `done` is called on the page afterwards (to check again).
pub fn run<T: EventEmitter<PageEvent>>(
    core: Arc<AppCore>,
    action: Action,
    cx: &mut Context<T>,
    done: impl FnOnce(&mut T, &mut Context<T>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                if let Some(what) = terminal_action(action.what) {
                    return core.setup_run(&action.kind, what, None, &tab_label(&action)).map(|changed| changed.agent);
                }
                match action.what {
                    Do::Computer | Do::Allow => bca_app_core::setup::setup_open(&core.cfg, "computer"),
                    Do::Notifications => bca_app_core::setup::setup_open(&core.cfg, "notifications"),
                    _ => bca_app_core::setup::setup_node_remove().map(drop),
                }
                .map(|()| None)
            })
            .await;
        let Some(this) = this.upgrade() else { return };
        this.update(cx, |page, cx| {
            match result {
                Ok(Some(agent)) => {
                    cx.emit(PageEvent::Refresh);
                    cx.emit(PageEvent::OpenAgent(agent));
                }
                Ok(None) => {}
                Err(e) => cx.emit(PageEvent::Error(e)),
            }
            done(page, cx);
            cx.notify();
        });
    })
    .detach();
}

/// Asks before Remove (it deletes BC Agents' Node and the agents installed with it), then runs it through `act`.
fn confirm_remove<T: 'static>(action: Action, window: &mut Window, cx: &mut Context<T>, act: fn(&mut T, Action, &mut Context<T>)) {
    let answer = window.prompt(
        PromptLevel::Warning,
        "Remove BC Agents' Node.js?",
        Some("The agents installed with it are removed too. Your own Node.js is not touched."),
        &["Remove", "Cancel"],
        cx,
    );
    cx.spawn(async move |this, cx| {
        if !matches!(answer.await, Ok(0)) {
            return;
        }
        let Some(this) = this.upgrade() else { return };
        this.update(cx, |page, cx| act(page, action, cx));
    })
    .detach();
}

fn state_color(state: State, cx: &gpui::App) -> Hsla {
    match state {
        State::Ready => cx.theme().primary,
        State::Missing => rgb(page::WARNING).into(),
        State::Note => rgb(0xff9500).into(),
        State::Info => cx.theme().muted_foreground,
    }
}

/// The rows, each with its buttons. `running` is the action under way (its button greys out); `act` runs a click.
pub fn rows<T: 'static>(
    id: &'static str,
    items: &[Item],
    running: Option<&Action>,
    cx: &mut Context<T>,
    act: fn(&mut T, Action, &mut Context<T>),
) -> AnyElement {
    let theme = cx.theme().clone();
    let mut col = v_flex().gap(px(2.));
    for (i, item) in items.iter().enumerate() {
        let mut buttons = h_flex().gap(px(6.)).flex_none();
        if let Some(command) = item.command.clone() {
            buttons = buttons.child(div().text_size(px(12.)).font_family("Menlo").child(command.clone())).child(page::button(
                SharedString::from(format!("{id}-copy-{i}")),
                "Copy",
                Look::Plain,
                true,
                cx,
                move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone())),
            ));
        }
        if let Some(url) = item.url.clone().filter(|_| item.action.is_none()) {
            buttons = buttons.child(page::button(SharedString::from(format!("{id}-page-{i}")), "Install Page", Look::Plain, true, cx, move |_, _, _| {
                let _ = bca::platform::open_target(&url);
            }));
        }
        for (n, action) in [&item.action, &item.also].into_iter().flatten().enumerate() {
            let busy = running.is_some();
            let look = if n == 0 && item.state != State::Ready { Look::Primary } else { Look::Plain };
            let look = if action.what == Do::NodeRemove { Look::Danger } else { look };
            let action = action.clone();
            let this = cx.entity().downgrade();
            buttons = buttons.child(page::button(
                SharedString::from(format!("{id}-act-{i}-{n}")),
                action_text(action.what),
                look,
                !busy,
                cx,
                move |_, window, cx| {
                    let action = action.clone();
                    let _ = this.update(cx, |page, cx| {
                        if action.what == Do::NodeRemove { confirm_remove(action, window, cx, act) } else { act(page, action, cx) }
                    });
                },
            ));
        }
        let detail = if running.is_some_and(|r| item.action.as_ref() == Some(r) || item.also.as_ref() == Some(r)) {
            "Working…".to_string()
        } else {
            item.detail.clone()
        };
        col = col.child(
            h_flex()
                .min_h(px(38.))
                .px(px(12.))
                .gap(px(10.))
                .rounded(px(8.))
                .when(i % 2 == 0, |r| r.bg(theme.muted))
                .child(div().size(px(8.)).flex_none().rounded_full().bg(state_color(item.state, cx)))
                .child(div().w(px(130.)).flex_none().font_weight(gpui::FontWeight::MEDIUM).child(item.label.clone()))
                .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(detail))
                .child(buttons),
        );
    }
    col.into_any_element()
}

/// The checklist page. Detection runs again every three seconds while it is open, so an install or sign-in that
/// finishes in its terminal tab shows here by itself, the browser runtime's install too; Computer Use is asked at
/// open and on Check Again (its doctor starts the helper).
pub struct ChecklistPage {
    core: Arc<AppCore>,
    report: Option<Report>,
    extras: Option<Extras>,
    running: Option<Action>,
    /// Docker and the agent image (Isolated mode), asked with the agents.
    isolation: Option<bca_app_core::isolation::Status>,
    build: bca_app_core::isolation::Build,
}

impl EventEmitter<PageEvent> for ChecklistPage {}

impl ChecklistPage {
    pub fn new(core: Arc<AppCore>, cx: &mut Context<Self>) -> Self {
        let detect = core.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                // The browser runtime is asked again only while it is not set up (its install may be running in a
                // tab); its doctor is cheap, unlike Computer Use's.
                let browser_pending = page.read_with(cx, |p, _| p.extras.as_ref().is_some_and(|e| !e.browser));
                let core = detect.clone();
                let (report, browser, isolation, build) = cx
                    .background_executor()
                    .spawn(async move {
                        let browser = browser_pending.then(|| bca_app_core::setup::browser_ready(&core.cfg));
                        (core.clis_report(), browser, core.isolation_status(), core.image_build_state())
                    })
                    .await;
                page.update(cx, |p, cx| {
                    p.report = Some(report);
                    p.isolation = Some(isolation);
                    p.build = build;
                    if let (Some(extras), Some(true)) = (p.extras.as_mut(), browser) {
                        extras.browser = true;
                    }
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
        .detach();
        let mut page = ChecklistPage { core, report: None, extras: None, running: None, isolation: None, build: Default::default() };
        page.check_extras(cx);
        page
    }

    fn check_extras(&mut self, cx: &mut Context<Self>) {
        self.extras = None;
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let extras = cx.background_executor().spawn(async move { bca_app_core::setup::setup_extras(&core.cfg) }).await;
            let Some(page) = this.upgrade() else { return };
            page.update(cx, |p, cx| {
                p.extras = Some(extras);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn act_card(&mut self, action: Action, _: &mut Window, cx: &mut Context<Self>) {
        self.act(action, cx);
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        if action.what == Do::BuildImage {
            // Runs on a thread of its own; its progress line shows in the row on the next checks.
            self.core.image_build_start();
            self.build = self.core.image_build_state();
            cx.notify();
            return;
        }
        self.running = Some(action.clone());
        run(self.core.clone(), action, cx, |p, cx| {
            p.running = None;
            p.check_extras(cx);
        });
    }
}

impl Render for ChecklistPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let subtitle = "What this computer needs before a first agent. Install, Sign In and Set Up run in a terminal tab, so you can watch them and answer their questions.";
        let (body, agents) = match &self.report {
            None => (page::note("Looking for agents…", cx), page::note("Looking for agents…", cx)),
            Some(report) => {
                let items = checks(report, self.extras.as_ref());
                let cards = crate::agentcards::cards(report);
                (
                    rows("check", &items, self.running.as_ref(), cx, Self::act),
                    crate::agentcards::grid("check-agents", &cards, self.running.as_ref(), None, cx, Self::act_card),
                )
            }
        };
        let again = cx.listener(|p, _, _, cx| {
            p.report = None;
            p.check_extras(cx);
            let core = p.core.clone();
            cx.spawn(async move |this, cx| {
                let report = cx.background_executor().spawn(async move { core.clis_report() }).await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    p.report = Some(report);
                    cx.notify();
                });
            })
            .detach();
        });
        let isolation_items = isolation_items(self.isolation.as_ref(), &self.build);
        let isolation = rows("isolation", &isolation_items, self.running.as_ref(), cx, Self::act);
        page::frame("checklist", "Setup Checklist", Some(subtitle.into()), cx)
            .child(page::card(cx).child(body))
            .child(page::section("Isolated Mode (Docker)", cx))
            .child(page::card(cx).child(isolation))
            .child(page::section("Agents", cx))
            .child(page::card(cx).child(agents))
            .child(h_flex().child(page::button("check-again", "Check Again", Look::Plain, self.running.is_none(), cx, again)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(kind: &str, installed: bool, install: Option<&str>) -> Found {
        Found {
            kind: kind.into(),
            name: kind.to_uppercase(),
            path: installed.then(|| format!("/bin/{kind}")),
            install_url: format!("https://example.invalid/{kind}"),
            install_command: install.map(String::from),
            login_command: None,
            signed_in: None,
            source: "built-in".into(),
            hooks: "none".into(),
            extra: false,
        }
    }

    fn report(agents: Vec<Found>, npm: bool, node_supported: bool) -> Report {
        Report {
            agents,
            tmux: Some("/opt/tmux".into()),
            tmux_bundled: true,
            npm: npm.then(|| "/usr/local/bin/npm".into()),
            shell_read: true,
            node: bca::node_runtime::Status { supported: node_supported, version: None, dir: "/h/.bca/runtime/node".into(), agents: Vec::new() },
        }
    }

    fn labels(items: &[Item]) -> Vec<(&str, State)> {
        items.iter().map(|i| (i.label.as_str(), i.state)).collect()
    }

    #[test]
    fn ready_needs_tmux_and_one_agent_but_not_a_sign_in() {
        assert!(ready(None), "nothing is flagged before detection answers");
        let mut r = report(vec![found("claude", false, Some("curl x | bash")), found("terminal", true, None)], true, true);
        assert!(!ready(Some(&r)), "the plain terminal is not an agent");
        r.agents[0].path = Some("/bin/claude".into());
        r.agents[0].signed_in = Some(false);
        assert!(ready(Some(&r)));
        r.tmux = None;
        assert!(!ready(Some(&r)));
    }

    #[test]
    fn missing_agents_offer_install_or_their_page_and_say_when_node_is_missing() {
        let r = report(
            vec![found("claude", false, Some("curl x | bash")), found("codex", false, Some("npm i -g codex")), found("kimi", false, None)],
            false,
            false,
        );
        let items: Vec<Item> = r.agents.iter().map(|a| agent_item(&r, a)).collect();
        assert_eq!(items[0].action, Some(Action::new(Do::Install, "claude", "CLAUDE")));
        assert_eq!((items[1].detail.as_str(), items[1].action.is_none(), items[1].url.is_some()), ("Needs Node.js", true, true));
        assert_eq!((items[2].detail.as_str(), items[2].action.is_none()), ("Not installed", true));
        // Where BC Agents can download its own Node, the npm agent gets Install too.
        let r = report(r.agents.clone(), false, true);
        assert_eq!(agent_item(&r, &r.agents[1]).action.map(|a| a.what), Some(Do::Install));
    }

    #[test]
    fn installed_agents_show_their_sign_in_and_extras_only_once_found() {
        let mut claude = found("claude", true, Some("curl x | bash"));
        claude.signed_in = Some(false);
        let mut codex = found("codex", true, Some("npm i -g codex"));
        codex.signed_in = Some(true);
        let mut aider = found("aider", false, None);
        aider.extra = true;
        let r = report(vec![claude, codex, found("gemini", false, Some("npm i -g gemini")), aider, found("terminal", true, None)], true, true);
        assert_eq!(agent_item(&r, &r.agents[0]).action.map(|a| a.what), Some(Do::Login));
        assert_eq!(agent_item(&r, &r.agents[1]).detail, "Installed, signed in");
        assert_eq!(shown_agents(&r).map(|a| a.kind.as_str()).collect::<Vec<_>>(), ["claude", "codex", "gemini"]);
        assert_eq!(labels(&checks(&r, None))[..2], [("tmux", State::Ready), ("Browser use", State::Info)]);
    }

    #[test]
    fn node_row_follows_bca_own_node() {
        let mut r = report(Vec::new(), false, true);
        assert_eq!(node_item(&r).map(|i| (i.state, i.action.map(|a| a.what))), Some((State::Info, Some(Do::Node))));
        r.npm = Some("/usr/local/bin/npm".into());
        assert_eq!(node_item(&r), None, "the person's own Node is enough");
        r.node.version = Some("v22.12.0".into());
        let item = node_item(&r).unwrap();
        assert_eq!((item.action.map(|a| a.what), item.also.map(|a| a.what)), (Some(Do::NodeUpdate), Some(Do::NodeRemove)));
        assert!(item.detail.contains("your own Node comes first"));
        r.node.supported = false;
        assert_eq!(node_item(&r), None);
    }

    #[test]
    fn extras_rows_follow_the_doctors() {
        let r = report(Vec::new(), true, true);
        let checking = extra_items(&r, None);
        assert_eq!(labels(&checking), [("Browser use", State::Info), ("Computer use", State::Info), ("Notifications", State::Info)]);
        let extras = Extras { browser: false, computer: "permissions".into() };
        let items = extra_items(&r, Some(&extras));
        assert_eq!(items[0].action.as_ref().map(|a| a.what), Some(Do::Browser));
        assert_eq!(items[1].action.as_ref().map(|a| a.what), Some(Do::Allow));
        let without_helper = Extras { browser: true, computer: "missing".into() };
        assert_eq!(labels(&extra_items(&r, Some(&without_helper))), [("Browser use", State::Ready), ("Notifications", State::Info)]);
    }

    #[test]
    fn isolation_rows_follow_docker_and_the_image() {
        use bca::sandbox::DockerState;
        use bca_app_core::isolation::{Build, Status};
        let idle = Build::default();
        assert_eq!(labels(&isolation_items(None, &idle)), [("Docker", State::Info), ("Agent image", State::Info)]);
        let missing = Status { docker: DockerState { problem: Some("Docker is not installed.".into()), ..DockerState::default() }, image: "i:1".into(), built: None };
        let items = isolation_items(Some(&missing), &idle);
        assert!(items[0].url.is_some() && items[1].action.is_none(), "install page, no Build without Docker");
        let desktop = DockerState { installed: true, running: true, vm: true, version: "29".into(), os: "Docker Desktop".into(), ..DockerState::default() };
        let unbuilt = Status { docker: desktop.clone(), image: "i:1".into(), built: None };
        let items = isolation_items(Some(&unbuilt), &idle);
        assert_eq!(items[0].state, State::Ready);
        assert_eq!(items[1].action.as_ref().map(|a| a.what), Some(Do::BuildImage));
        let building = Build { running: true, line: "#5 npm install".into(), done: None };
        assert!(isolation_items(Some(&unbuilt), &building)[1].detail.contains("npm install"));
        let built = Status { built: Some(1_770_000_000), ..unbuilt };
        assert_eq!((isolation_items(Some(&built), &idle)[1].state, isolation_items(Some(&built), &idle)[1].detail.as_str()), (State::Ready, "i:1 built (1770 MB)"));
        let rootful = Status { docker: DockerState { vm: false, os: "Fedora".into(), ..desktop }, ..built };
        assert_eq!(isolation_items(Some(&rootful), &idle)[0].state, State::Note, "rootful Docker on Linux is flagged");
    }

    #[test]
    fn missing_tmux_offers_its_command() {
        let mut r = report(Vec::new(), true, true);
        r.tmux = None;
        let item = tmux_item(&r);
        assert_eq!((item.state, item.command.as_deref()), (State::Missing, Some("brew install tmux")));
    }

    #[test]
    fn buttons_and_tab_names() {
        assert_eq!(action_text(Do::Login), "Sign In");
        assert_eq!(action_text(Do::NodeRemove), "Remove…");
        assert_eq!(tab_label(&Action::new(Do::Install, "codex", "Codex")), "Install Codex");
        assert_eq!(tab_label(&Action::other(Do::Browser)), "Browser Setup");
        assert_eq!(terminal_action(Do::Computer), None);
        assert_eq!(terminal_action(Do::NodeUpdate), Some("node-update"));
    }
}
