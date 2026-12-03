//! How much memory each agent takes, and how full the machine is (user, 11-10: "like Orca does" count windows and
//! memory). An agent's memory is the footprint Activity Monitor shows ("Memory"), summed over its pane's process tree
//! (Claude starts MCP servers and shells under it). The machine's figures are the kernel's free-memory percentage,
//! the number Orca's `diagnostics memory` reports as host used.
//!
//! After Orca's resource manager (11-10): CPU next to memory, BC Agents itself split into the app, its web page
//! (WebKit runs the page in separate processes launchd starts, so they are not our children) and tmux, and
//! terminals in our tmux that no agent owns, which would otherwise take memory nobody sees.
//!
//! The measuring itself (process trees, footprints, the Mac's pressure and swap) is `bca::memory`, which
//! `bca status` shares (#285). Called every few seconds off the main thread (`resources_get`).

use serde::Serialize;
use bca::agent;
use bca::app_session::{self, Seen};
use bca::memory::{Host, Procs, WarnGate, footprint};
use bca::status::Status;
use bca::tmux::Tmux;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::Mutex;

#[derive(Serialize, Debug, PartialEq)]
pub struct AgentMem {
    pub name: String,
    pub bytes: u64,
    /// Processes in its tree (the agent itself, MCP servers, shells it runs).
    pub processes: usize,
    /// `ps` %CPU summed over the tree: 100 is one core busy.
    pub cpu: f32,
    /// Offered for closing to free memory, as it is now (`app_session::idle_offer`); `None` when it is not.
    pub offer: Option<Seen>,
}

#[derive(Serialize, Debug, Default)]
pub struct BcaMem {
    pub app: u64,
    /// WebKit's page, GPU and network processes working for this app.
    pub web: u64,
    pub tmux: u64,
    pub cpu: f32,
}

/// A tmux pane no agent record points at.
#[derive(Serialize, Debug, PartialEq)]
pub struct Stray {
    pub session: String,
    pub bytes: u64,
    pub cpu: f32,
}

#[derive(Serialize, Debug)]
pub struct Resources {
    /// Live agents, biggest first.
    pub agents: Vec<AgentMem>,
    pub bca: BcaMem,
    pub strays: Vec<Stray>,
    pub host_total: u64,
    /// Percent of memory in use (100 minus the kernel's free percentage).
    pub host_used_percent: u32,
    /// 1 normal, 2 warning, 4 critical (`kern.memorystatus_vm_pressure_level`).
    pub pressure: u32,
    pub swap_used: u64,
    pub swap_total: u64,
    /// Pressure just reached warning: the page sends its one notification (`WarnGate`).
    pub warn: bool,
}

/// `(pane_id, pane_pid, session)` from `list-panes -a -F '#{pane_id} #{pane_pid} #{session_name}'`.
pub fn parse_panes(out: &str) -> Vec<(String, i32, String)> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, ' ');
            Some((it.next()?.to_string(), it.next()?.parse().ok()?, it.next()?.to_string()))
        })
        .collect()
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// libsystem's answer to "which app is this process working for" (what Activity Monitor uses to file
    /// WebKit's helpers under the app). Not in a public header, exported since macOS 10.14.
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
}

/// WebKit's helper processes working for `owner`. Elsewhere the webview's helpers are not this lookup's to find.
#[cfg(not(target_os = "macos"))]
fn web_helpers(_owner: i32, _procs: &Procs) -> Vec<i32> {
    Vec::new()
}

/// WebKit's helper processes working for `owner`.
#[cfg(target_os = "macos")]
fn web_helpers(owner: i32, procs: &Procs) -> Vec<i32> {
    let ps = bca::platform::command("pgrep").args(["-f", "com.apple.WebKit"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    ps.unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse::<i32>().ok())
        // SAFETY: takes a pid and returns one; no memory is shared.
        .filter(|&p| procs.contains(p) && unsafe { responsibility_get_pid_responsible_for_pid(p) } == owner)
        .collect()
}

/// Each live conversation's tree, biggest first, from its pane's process. One whose process the sample does not list
/// (a pane started after it was taken) is left out, not shown as 0 MB: no figure, and none in totals or the warning.
fn agent_mems(live: &[(String, i32, Option<Seen>)], procs: &Procs) -> Vec<AgentMem> {
    let mut agents: Vec<AgentMem> = live
        .iter()
        .filter_map(|(name, pid, offer)| {
            let u = procs.measure(*pid)?;
            Some(AgentMem { name: name.clone(), bytes: u.bytes, processes: u.processes, cpu: u.cpu, offer: offer.clone() })
        })
        .collect();
    agents.sort_by_key(|a| std::cmp::Reverse(a.bytes));
    agents
}

/// Whether to warn now; one gate for the app, so a reloaded page does not warn again.
static WARN: Mutex<Option<WarnGate>> = Mutex::new(None);

pub fn collect() -> Resources {
    let procs = Procs::snapshot();
    let tmux = Tmux::from_env();
    let tmux_panes = parse_panes(&tmux.run(["list-panes", "-a", "-F", "#{pane_id} #{pane_pid} #{session_name}"]).unwrap_or_default());
    let pane_pid = |id: &str| tmux_panes.iter().find(|(p, _, _)| p == id).map(|(_, pid, _)| *pid);
    let panes = tmux.panes();
    let (records, _) = agent::list();
    let live: Vec<(String, i32, Option<Seen>)> = records
        .iter()
        .filter(|a| a.effective_status(&panes) != Status::Exited)
        .filter_map(|a| Some((a.name.clone(), pane_pid(a.pane_id.as_deref()?)?, app_session::idle_offer(a, &panes))))
        .collect();
    let agents = agent_mems(&live, &procs);
    let owned: Vec<&str> = records.iter().filter_map(|a| a.pane_id.as_deref()).collect();
    let mut strays: Vec<Stray> = tmux_panes
        .iter()
        .filter(|(id, _, _)| !owned.contains(&id.as_str()))
        .filter_map(|(_, pid, session)| {
            let u = procs.measure(*pid)?;
            Some(Stray { session: session.clone(), bytes: u.bytes, cpu: u.cpu })
        })
        .collect();
    strays.sort_by_key(|s| std::cmp::Reverse(s.bytes));
    let me = std::process::id() as i32;
    let server = tmux.run(["display-message", "-p", "#{pid}"]).ok().and_then(|p| p.trim().parse::<i32>().ok());
    let app = procs.sum(&[me], footprint);
    let web = procs.sum(&web_helpers(me, &procs), footprint);
    let tmux_use = procs.sum(server.as_slice(), footprint);
    let bca = BcaMem { app: app.bytes, web: web.bytes, tmux: tmux_use.bytes, cpu: app.cpu + web.cpu + tmux_use.cpu };
    let host = Host::read();
    let warn = WARN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(WarnGate::default).observe(host.pressure, agent::now_secs());
    Resources {
        agents,
        bca,
        strays,
        host_total: host.total,
        host_used_percent: host.used_percent,
        pressure: host.pressure_level,
        swap_used: host.swap_used,
        swap_total: host.swap_total,
        warn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_missing_from_the_sample_is_unmeasured_not_zero() {
        let procs = Procs::parse("10 1 2048 0.0\n11 10 1024 0.0\n20 1 4096 0.0\n");
        let live = [("small".to_string(), 10, None), ("new".to_string(), 30, None), ("big".to_string(), 20, None)];
        let mems = agent_mems(&live, &procs);
        assert_eq!(mems.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["big", "small"], "{mems:?}");
        assert_eq!(mems[1].processes, 2);
    }

    #[test]
    fn panes_keep_session_names_with_spaces() {
        assert_eq!(
            parse_panes("%1 501 claude-Workspace\n%7 900 my odd session\nbroken\n"),
            [("%1".into(), 501, "claude-Workspace".into()), ("%7".into(), 900, "my odd session".into())]
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn this_app_owns_no_webkit_helpers_but_the_lookup_answers() {
        // SAFETY: as in web_helpers.
        assert_eq!(unsafe { responsibility_get_pid_responsible_for_pid(std::process::id() as i32) }, std::process::id() as i32);
        assert!(web_helpers(std::process::id() as i32, &Procs::default()).is_empty());
    }
}
