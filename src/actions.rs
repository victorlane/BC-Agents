//! The actions shared by the sidebar keys and the context menu: jump, split, own page, even out, Finder, resume,
//! close.
//!
//! A page is a tmux window, and pane 0 is the sidebar. An agent is identified by its pane_id; which page it is on
//! is looked up from tmux each time (`Tmux::panes`), never from the window_id in the agent's file.

use crate::agent::{self, Agent, PaneInfo, Res, now_secs};
use crate::commands::{open_agent_window, write_claude_hooks};
use crate::launch::model_flags;
use crate::status::Status;
use crate::tabs::page_name;
use crate::tmux::{SIDEBAR_WIDTH, Tmux, page_panes};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Jump,
    Right,
    Below,
    Own,
    Even,
    Finder,
    Resume,
    Close,
}

impl Action {
    pub fn parse(name: &str) -> Option<Action> {
        Some(match name {
            "jump" => Action::Jump,
            "right" => Action::Right,
            "below" => Action::Below,
            "own" => Action::Own,
            "even" => Action::Even,
            "finder" => Action::Finder,
            "resume" => Action::Resume,
            "close" => Action::Close,
            _ => return None,
        })
    }
}

/// The current page: the window the user is looking at when `bca act` starts.
pub fn current_window(tmux: &Tmux) -> Res<String> {
    let mut args = vec!["display-message".to_string(), "-p".to_string()];
    if let Some(pane) = crate::tmux::own_pane(tmux) {
        args.extend(["-t".to_string(), pane]);
    }
    args.push("#{window_id}".to_string());
    tmux.run(args)
}

/// Runs `action` on the agent called `name`; `page` is the current page (window id).
pub fn run(tmux: &Tmux, bca: &str, action: Action, name: &str, page: &str) -> Res<()> {
    agent::check_name(name)?;
    let agent = agent::load(name)?.ok_or_else(|| format!("No agent named {name}"))?;
    match action {
        Action::Jump => jump(tmux, window_of(&agent, &tmux.panes()), &agent),
        Action::Right => join(tmux, &agent, &tmux.panes(), page, "-h"),
        Action::Below => join(tmux, &agent, &tmux.panes(), page, "-v"),
        Action::Own => own(tmux, bca, &agent, &tmux.panes()),
        Action::Even => even(tmux, page),
        Action::Finder => open_in_finder(&agent),
        Action::Resume => resume(tmux, bca, &agent),
        Action::Close => close(tmux, &agent.name),
    }
}

fn window_of<'a>(agent: &Agent, panes: &'a HashMap<String, PaneInfo>) -> Option<&'a str> {
    agent.pane_id.as_ref().and_then(|p| panes.get(p)).map(|info| info.window_id.as_str())
}

/// Where the agent's pane is right now; an error when the pane is gone.
fn live<'a>(agent: &'a Agent, panes: &'a HashMap<String, PaneInfo>) -> Res<(&'a str, &'a PaneInfo)> {
    agent
        .pane_id
        .as_deref()
        .and_then(|p| panes.get(p).map(|info| (p, info)))
        .ok_or_else(|| format!("The pane of {} is gone", agent.name))
}

/// Jumps to an agent: selects the window, then the pane. `window` comes from tmux, not from the file.
pub fn jump(tmux: &Tmux, window: Option<&str>, agent: &Agent) -> Res<()> {
    let (Some(window), Some(pane)) = (window, agent.pane_id.as_deref()) else {
        return Err(format!("The pane of {} is gone", agent.name));
    };
    tmux.run(["select-window", "-t", window])?;
    tmux.run(["select-pane", "-t", pane])?;
    Ok(())
}

fn restore_sidebar(tmux: &Tmux, sidebar: &str) -> Res<()> {
    tmux.run(["resize-pane", "-t", sidebar, "-x", SIDEBAR_WIDTH]).map(|_| ())
}

/// Moves the agent beside others on the current page: `direction` is `-h` (right) or `-v` (below).
/// The target is the page's highest pane_index pane other than the sidebar; on a page with only the sidebar, it
/// goes to the sidebar's right.
fn join(tmux: &Tmux, agent: &Agent, panes: &HashMap<String, PaneInfo>, page: &str, direction: &str) -> Res<()> {
    let (pane, info) = live(agent, panes)?;
    if info.window_id == page {
        return Err("Already on this page".to_string());
    }
    let here = page_panes(panes, page);
    let Some((_, sidebar)) = here.first() else {
        return Err(format!("Page {page} has no sidebar, so nothing can join it"));
    };
    let target = if here.len() > 1 { &here[here.len() - 1].1 } else { sidebar };
    tmux.run(["join-pane", direction, "-d", "-s", pane, "-t", target])?;
    restore_sidebar(tmux, sidebar)?;
    settle_pages(tmux, &[&info.window_id, page])?;
    tmux.run(["select-pane", "-t", pane])?;
    Ok(())
}

/// Own page: breaks the pane out into a new window, opens a sidebar on its left, and switches to it.
fn own(tmux: &Tmux, bca: &str, agent: &Agent, panes: &HashMap<String, PaneInfo>) -> Res<()> {
    let (pane, info) = live(agent, panes)?;
    let neighbours = page_panes(panes, &info.window_id).iter().filter(|(index, id)| *index != 0 && id != pane).count();
    if neighbours == 0 {
        return Err("Already on its own page".to_string());
    }
    let new_window = tmux.run(["break-pane", "-d", "-P", "-F", "#{window_id}", "-s", pane])?;
    tmux.run(["set-option", "-w", "-t", &new_window, "allow-rename", "off"])?;
    tmux.run(["set-option", "-w", "-t", &new_window, "automatic-rename", "off"])?;
    tmux.run(["split-window", "-h", "-b", "-l", SIDEBAR_WIDTH, "-t", pane, &crate::tmux::sidebar_command(bca)])?;
    settle_pages(tmux, &[&info.window_id, &new_window])?;
    tmux.run(["select-window", "-t", &new_window])?;
    tmux.run(["select-pane", "-t", pane])?;
    Ok(())
}

/// A pane's position and size (in terminal cells).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub pane: String,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

/// How to even out the panes.
#[derive(Debug, PartialEq, Eq)]
pub enum EvenPlan {
    /// Side by side in a row: each pane's target width except the last (which takes what is left).
    Widths(Vec<(String, u32)>),
    /// Stacked in a column: each pane's target height except the last.
    Heights(Vec<(String, u32)>),
    /// Both side by side and stacked: left to tmux's own `select-layout -E`.
    Mixed,
}

/// Splits `total` cells among `count` panes, with a 1-cell divider between panes; the remainder goes to the first
/// ones.
pub fn even_sizes(total: u32, count: u32) -> Vec<u32> {
    let usable = total.saturating_sub(count.saturating_sub(1));
    (0..count).map(|i| usable / count + u32::from(i < usable % count)).collect()
}

/// How to even out the page's panes other than the sidebar: equal widths when all are in one row, equal heights
/// when all are in one column. The sidebar takes `sidebar_width` cells on the left plus a divider.
pub fn plan_even(agents: &[Geometry], window_width: u32, window_height: u32, sidebar_width: u32) -> EvenPlan {
    let same = |f: fn(&Geometry) -> u32| agents.iter().all(|g| f(g) == f(&agents[0]));
    let take_all_but_last = |ordered: Vec<&Geometry>, sizes: Vec<u32>| -> Vec<(String, u32)> {
        ordered.iter().zip(sizes).take(agents.len() - 1).map(|(g, size)| (g.pane.clone(), size)).collect()
    };
    let count = agents.len() as u32;
    if agents.len() < 2 {
        EvenPlan::Widths(Vec::new())
    } else if same(|g| g.top) && same(|g| g.height) {
        let mut ordered: Vec<&Geometry> = agents.iter().collect();
        ordered.sort_by_key(|g| g.left);
        EvenPlan::Widths(take_all_but_last(ordered, even_sizes(window_width.saturating_sub(sidebar_width + 1), count)))
    } else if same(|g| g.left) && same(|g| g.width) {
        let mut ordered: Vec<&Geometry> = agents.iter().collect();
        ordered.sort_by_key(|g| g.top);
        EvenPlan::Heights(take_all_but_last(ordered, even_sizes(window_height, count)))
    } else {
        EvenPlan::Mixed
    }
}

/// `list-panes`, one `pane_id left top width height` per line.
fn parse_geometry(listing: &str) -> Vec<Geometry> {
    listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(' ');
            let pane = parts.next()?.to_string();
            let mut number = || parts.next()?.parse().ok();
            Some(Geometry { pane, left: number()?, top: number()?, width: number()?, height: number()? })
        })
        .collect()
}

/// Evens out the current page's agent panes, keeping the sidebar at 32 columns.
fn even(tmux: &Tmux, page: &str) -> Res<()> {
    let panes = tmux.panes();
    let here = page_panes(&panes, page);
    let Some((_, sidebar)) = here.first() else {
        return Err(format!("Page {page} has no sidebar"));
    };
    let listing = tmux.run(["list-panes", "-t", page, "-F", "#{pane_id} #{pane_left} #{pane_top} #{pane_width} #{pane_height}"])?;
    let agents: Vec<Geometry> = parse_geometry(&listing).into_iter().filter(|g| g.pane != *sidebar).collect();
    let size = tmux.run(["display-message", "-p", "-t", page, "#{window_width} #{window_height}"])?;
    let (width, height) = size
        .split_once(' ')
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .ok_or_else(|| format!("Could not read the window size: {size:?}"))?;
    let sidebar_width = SIDEBAR_WIDTH.parse().expect("the sidebar width is a constant");
    match plan_even(&agents, width, height, sidebar_width) {
        EvenPlan::Widths(sizes) => resize_in_order(tmux, "-x", &sizes)?,
        EvenPlan::Heights(sizes) => resize_in_order(tmux, "-y", &sizes)?,
        EvenPlan::Mixed => {
            tmux.run(["select-layout", "-E", "-t", &agents[0].pane])?;
        }
    }
    restore_sidebar(tmux, sidebar)
}

/// Sets sizes front to back: each resize takes its room from the next pane.
fn resize_in_order(tmux: &Tmux, axis: &str, sizes: &[(String, u32)]) -> Res<()> {
    for (pane, size) in sizes {
        tmux.run(["resize-pane", "-t", pane, axis, &size.to_string()])?;
    }
    Ok(())
}

fn open_in_finder(agent: &Agent) -> Res<()> {
    crate::platform::open_target(&agent.cwd).map_err(Into::into)
}

/// Resumes an exited session. If the pane is still there (a dead pane kept by remain-on-exit) it restarts in place
/// with the same pane_id; if the pane is gone it opens a new page.
fn resume(tmux: &Tmux, bca: &str, agent: &Agent) -> Res<()> {
    // One launch at a time, decided on what is there now (see `agent::Launch`): what the caller saw may predate a
    // create or another Resume that has since given this agent a live pane.
    let _launch = agent::Launch::begin(&agent.name)?;
    let _starting = tmux.start_lock()?;
    let agent = &agent::load(&agent.name)?.ok_or_else(|| format!("{} is gone", agent.name))?;
    let panes = &tmux.known_panes()?;
    let abandoned = agent.pane_id.is_none() && agent.status == Status::Starting;
    if !abandoned && agent.effective_status(panes) != Status::Exited {
        return Err(format!("{} is still running", agent.name));
    }
    let settings = write_claude_hooks(agent.kind, bca)?;
    let memory = crate::hindsight::for_dir(&agent.cwd);
    // Decided and written on the record as it is now, under the lock every hook takes: a hook that finished while
    // tmux was asked (a prompt, the id of its conversation) is part of the decision and is kept.
    let (launch, before, written) = {
        let _lock = agent::lock()?;
        let current = agent::load(&agent.name)?.ok_or_else(|| format!("{} is gone", agent.name))?;
        let pick = model_flags(current.kind, current.model.as_deref(), current.effort.as_deref());
        // What it opens, decided as in the app (`Agent::launch_intent`).
        let intent = current.launch_intent(false);
        let launch = crate::app_session::launch_for(&intent, &current, bca, &settings, &pick, memory.as_ref());
        // Write the file before starting the process, so this write cannot overwrite the new process's first hook
        let written = current.relaunching(Status::Starting, intent == agent::LaunchIntent::Fresh);
        agent::save(&written)?;
        (launch, current, written)
    };
    let launched = match written.pane_id.as_ref().filter(|p| panes.contains_key(*p)) {
        Some(pane) => tmux
            .run(["set-option", crate::tmux::USER_PANE_SCOPE, "-t", pane, "@bca_status", agent::initial_tab_status(written.kind).name()])
            .and_then(|_| {
                let id = format!("BCA_ID={}", written.name);
                tmux.run(["respawn-pane", "-k", "-t", pane, "-c", &written.cwd, "-e", &id, &launch]).map(|_| ())
            }),
        None => open_agent_window(tmux, bca, &written, &launch, &[]).map(|_| ()),
    };
    if launched.is_err() {
        // Nothing was started: reconciled field by field as in the app (`Agent::after_failed_relaunch`), so a hook's
        // newer id and any turn stay, and otherwise the identity it would have replaced comes back.
        let _lock = agent::lock()?;
        if let Some(current) = agent::load(&written.name)? {
            let kept = current.after_failed_relaunch(&before, &written);
            agent::save(&Agent { status: Status::Exited, status_since: now_secs(), ..kept })?;
        }
    }
    launched
}

/// Keep the record until the pane is gone, then close the window if only the sidebar remains.
fn close(tmux: &Tmux, name: &str) -> Res<()> {
    let _launch = agent::Launch::begin(name)?;
    let _starting = tmux.start_lock()?;
    let agent = agent::load(name)?.ok_or_else(|| format!("{name} is gone"))?;
    let window = if let Some(pane) = agent.pane_id.as_deref()
        && let Some(info) = tmux.known_panes()?.remove(pane)
    {
        // An earlier release could already have stored the same pane for two conversations after a restart.
        if agent::list().0.iter().any(|other| other.name != name && other.pane_id.as_deref() == Some(pane)) {
            return Err(format!("{name}: multiple conversations refer to pane {pane}; cannot close it safely"));
        }
        tmux.run(["kill-pane", "-t", pane])?;
        Some(info.window_id)
    } else {
        None
    };
    {
        let _lock = agent::lock()?;
        agent::remove(name)?;
    }
    if let Some(window) = window {
        settle_pages(tmux, &[&window])?;
    }
    Ok(())
}

/// Tidies pages whose panes moved: a page with only the sidebar left is closed, the others get their names
/// recomputed from their agents.
fn settle_pages(tmux: &Tmux, windows: &[&str]) -> Res<()> {
    let panes = tmux.panes();
    let (agents, _) = agent::list();
    let mut seen: Vec<&str> = Vec::new();
    for window in windows {
        if seen.contains(window) {
            continue;
        }
        seen.push(window);
        let here = page_panes(&panes, window);
        match here.len() {
            0 => {}
            1 => {
                tmux.run(["kill-window", "-t", window])?;
            }
            _ => {
                let names: Vec<String> = here
                    .iter()
                    .filter_map(|(_, pane)| agents.iter().find(|a| a.pane_id.as_ref() == Some(pane)))
                    .map(|a| a.name.clone())
                    .collect();
                tmux.run(["rename-window", "-t", window, &page_name(&names)])?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(pane: &str, left: u32, top: u32, width: u32, height: u32) -> Geometry {
        Geometry { pane: pane.to_string(), left, top, width, height }
    }

    fn sized(items: &[(&str, u32)]) -> Vec<(String, u32)> {
        items.iter().map(|(p, n)| (p.to_string(), *n)).collect()
    }

    #[test]
    fn action_names() {
        for (name, want) in [
            ("jump", Action::Jump),
            ("right", Action::Right),
            ("below", Action::Below),
            ("own", Action::Own),
            ("even", Action::Even),
            ("finder", Action::Finder),
            ("resume", Action::Resume),
            ("close", Action::Close),
        ] {
            assert_eq!(Action::parse(name), Some(want));
        }
        assert_eq!(Action::parse("explode"), None);
    }

    #[test]
    fn even_sizes_split_with_borders_and_spread_remainder() {
        assert_eq!(even_sizes(87, 2), [43, 43]);
        assert_eq!(even_sizes(88, 2), [44, 43]);
        assert_eq!(even_sizes(167, 3), [55, 55, 55]);
        assert_eq!(even_sizes(30, 2), [15, 14]);
        assert_eq!(even_sizes(50, 1), [50]);
    }

    #[test]
    fn two_side_by_side_get_equal_widths() {
        // A 120-column window: sidebar 32 + divider 1 + left 60 + divider 1 + right 26
        let agents = [g("%2", 33, 0, 60, 29), g("%3", 94, 0, 26, 29)];
        assert_eq!(plan_even(&agents, 120, 30, 32), EvenPlan::Widths(sized(&[("%2", 43)])));
    }

    #[test]
    fn three_in_a_row_ordered_by_position_not_by_input() {
        let agents = [g("%9", 130, 0, 30, 40), g("%2", 33, 0, 60, 40), g("%5", 94, 0, 35, 40)];
        assert_eq!(plan_even(&agents, 160, 41, 32), EvenPlan::Widths(sized(&[("%2", 42), ("%5", 42)])));
    }

    #[test]
    fn stacked_panes_get_equal_heights() {
        let agents = [g("%3", 33, 16, 87, 13), g("%2", 33, 0, 87, 15)];
        assert_eq!(plan_even(&agents, 120, 30, 32), EvenPlan::Heights(sized(&[("%2", 15)])));
    }

    #[test]
    fn l_shaped_page_falls_back_to_tmux_spread() {
        let agents = [g("%2", 33, 0, 40, 29), g("%3", 74, 0, 46, 14), g("%4", 74, 15, 46, 14)];
        assert_eq!(plan_even(&agents, 120, 30, 32), EvenPlan::Mixed);
    }

    #[test]
    fn single_agent_needs_no_resizing() {
        assert_eq!(plan_even(&[g("%2", 33, 0, 87, 29)], 120, 30, 32), EvenPlan::Widths(Vec::new()));
    }

    #[test]
    fn geometry_lines_parse() {
        let got = parse_geometry("%1 0 0 32 29\n%2 33 0 87 29\nbroken\n");
        assert_eq!(got, [g("%1", 0, 0, 32, 29), g("%2", 33, 0, 87, 29)]);
    }
}
