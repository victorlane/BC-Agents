//! Background programs left running by a build signed with another certificate (F28).
//!
//! macOS ties folder grants to the code signature. After an update that changes the signing certificate,
//! programs the previous build started (its terminal server, browser helpers, remote gateway) keep running and
//! keep asking for folder access on the old build's behalf; each Allow is stored for whichever signature asked,
//! so old and new take turns asking forever. On launch, when the signature differs from the one recorded last
//! time, the helpers are stopped or restarted and an old terminal server is reported so the window can offer to
//! restart the chats: they hold running work, so they are never stopped without the user. With no record yet
//! (the first launch of a build with this check) the previous signer is unknown: programs that predate this
//! install only produce the notice.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub started: SystemTime,
    pub command: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Browser helpers orphaned under launchd: stopped, they start again on the next `bca browser` call.
    pub stop: Vec<i32>,
    /// The remote gateway's launchd job is restarted when its process predates the change.
    pub restart_remote: bool,
    /// The chats' terminal server predates the change.
    pub old_terminal_server: bool,
}

/// `[[dd-]hh:]mm:ss` from `ps -o etime=`.
pub fn parse_etime(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let parts: Vec<u64> = rest.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let secs = match parts.as_slice() {
        [m, s] => m * 60 + s,
        [h, m, s] => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(Duration::from_secs(days * 86_400 + secs))
}

/// One line of `ps -axo pid=,ppid=,etime=,command=`.
pub fn parse_ps_line(line: &str, now: SystemTime) -> Option<Proc> {
    let mut it = line.split_whitespace();
    let pid = it.next()?.parse().ok()?;
    let ppid = it.next()?.parse().ok()?;
    let started = now.checked_sub(parse_etime(it.next()?)?)?;
    let command = it.collect::<Vec<_>>().join(" ");
    Some(Proc { pid, ppid, started, command })
}

/// Helpers that hold no chat: browser daemons, and the Computer Use helper (signed like the app, so an old copy
/// asks for permission under the old signature too). Each starts again when next used.
fn is_helper(command: &str) -> bool {
    let browser = command.contains("/.bca/")
        && ["playwright", "browser.cjs", "chrome-session"].iter().any(|k| command.contains(k))
        // Started by Chrome for the extension, not by BC Agents.
        && !command.contains("native-host");
    browser || command.contains("BC Agents Computer Use.app/")
}

/// What to do, given the processes, whether the signature is known to have changed (`None`: no record yet),
/// when this build was put in place, and the chats' terminal server pid with its recorded signature state.
pub fn plan(procs: &[Proc], changed: Option<bool>, installed_at: SystemTime, terminal_server: Option<i32>, terminal_server_old: bool) -> Plan {
    let mut out = Plan::default();
    if changed == Some(false) {
        // Same signature: only a terminal server recorded as started under the old one is still old.
        out.old_terminal_server = terminal_server_old && terminal_server.is_some();
        return out;
    }
    // A known change makes everything running stale; with no record, only what predates this install.
    let stale = |p: &Proc| changed == Some(true) || p.started < installed_at;
    for p in procs.iter().filter(|p| stale(p)) {
        if p.ppid == 1 && is_helper(&p.command) {
            out.stop.push(p.pid);
        } else if p.command.contains("bca-remote serve") {
            out.restart_remote = true;
        } else if Some(p.pid) == terminal_server {
            out.old_terminal_server = true;
        }
    }
    out
}

/// The leaf signing authority (`Developer ID Application: …`, `Apple Development: …`) or `adhoc`.
fn signer(bundle: &Path) -> Option<String> {
    let out = bca::platform::command("/usr/bin/codesign").arg("-dvv").arg(bundle).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    if let Some(a) = text.lines().find_map(|l| l.strip_prefix("Authority=")) {
        return Some(a.trim().to_string());
    }
    text.contains("Signature=adhoc").then(|| "adhoc".into())
}

/// When this bundle was put in place: its folder's change time is set by the move or copy into place,
/// unlike the modification time, which archives and `ditto` keep from the build.
fn installed_at(bundle: &Path) -> Option<SystemTime> {
    let m = std::fs::metadata(bundle).ok()?;
    let (_, _, _, (changed, _)) = bca::platform::file_identity(&m);
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(changed.max(0) as u64))
}

fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    (contents.file_name()? == "Contents").then(|| contents.parent().map(Path::to_path_buf)).flatten()
}

fn processes() -> Vec<Proc> {
    let Ok(out) = bca::platform::command("/bin/ps").args(["-xo", "pid=,ppid=,etime=,command="]).output() else { return vec![] };
    let now = SystemTime::now();
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| parse_ps_line(l, now)).collect()
}

fn terminal_server_pid(socket: &str) -> Option<i32> {
    let tmux = bca::tmux::tmux_bin_for(socket);
    let out = bca::platform::command(tmux).args(["-L", socket, "display-message", "-p", "#{pid}"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Record {
    signer: String,
    /// The terminal server found running under a previous signature, until it is replaced.
    #[serde(default)]
    old_terminal_server: Option<i32>,
}

fn record_file(home: &Path) -> PathBuf {
    home.join("signature.json")
}

fn terminal_chats(socket: &str) -> usize {
    let tmux = bca::tmux::tmux_bin_for(socket);
    bca::platform::command(tmux).args(["-L", socket, "list-sessions", "-F", "x"]).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().count()).unwrap_or(0)
}

fn act(p: &Plan) {
    for pid in &p.stop {
        bca::platform::terminate_pid(*pid as u32);
    }
    if !p.stop.is_empty() {
        eprintln!("bca-app: stopped {} helper(s) left by an older build; agent browser sessions in them end", p.stop.len());
    }
    if p.restart_remote {
        let uid = bca::platform::user_id();
        let target = format!("gui/{uid}/eu.bmlabs.bcagents.remote");
        let _ = bca::platform::command("/bin/launchctl").args(["kickstart", "-k", &target]).output();
    }
}

/// What the window shows after launch: leftovers from an older build need the user, and how many chats
/// a restart would stop.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Notice {
    pub chats: usize,
}

/// Runs once at launch. On a known signature change the browser helpers and remote server are handled at once.
/// With no record yet the previous signer is unknown, so nothing is stopped: leftovers from before this install
/// only produce the notice, and the user decides.
pub fn sweep(home: &Path, socket: &str) -> Option<Notice> {
    let bundle = std::env::current_exe().ok().and_then(|e| bundle_of(&e))?;
    let (now_signer, installed) = (signer(&bundle)?, installed_at(&bundle)?);
    let previous: Option<Record> = std::fs::read(record_file(home)).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let changed = previous.as_ref().map(|r| r.signer != now_signer);
    let server = terminal_server_pid(socket);
    let recorded_old = previous.as_ref().and_then(|r| r.old_terminal_server);
    let p = plan(&processes(), changed, installed, server, recorded_old.is_some() && recorded_old == server);
    let leftovers = match changed {
        Some(true) => {
            act(&p);
            p.old_terminal_server
        }
        Some(false) => p.old_terminal_server,
        None => p != Plan::default(),
    };
    // With no record and leftovers, the server is remembered as "maybe old" until the user answers.
    let old = (leftovers && p.old_terminal_server).then_some(server).flatten();
    let record = Record { signer: now_signer, old_terminal_server: old };
    if let Ok(text) = serde_json::to_string(&record) {
        let _ = crate::config::write_atomic(&record_file(home), &text);
    }
    leftovers.then(|| Notice { chats: if p.old_terminal_server { terminal_chats(socket) } else { 0 } })
}

/// The notice's button: everything from before this install stops (browser helpers, remote server restart)
/// and the chats' terminal server ends; each chat comes back when it is opened, work in progress does not.
pub fn restart_terminal_server(home: &Path, socket: &str) -> Result<(), String> {
    if let Some(installed) = std::env::current_exe().ok().and_then(|e| bundle_of(&e)).and_then(|b| installed_at(&b)) {
        act(&plan(&processes(), None, installed, None, false));
    }
    let tmux = bca::tmux::tmux_bin_for(socket);
    if terminal_server_pid(socket).is_some() {
        let out = bca::platform::command(tmux).args(["-L", socket, "kill-server"]).output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
    }
    forget_old_terminal_server(home);
    Ok(())
}

/// "Not now": the notice is not shown again for this terminal server.
pub fn forget_old_terminal_server(home: &Path) {
    if let Ok(bytes) = std::fs::read(record_file(home)) {
        if let Ok(mut r) = serde_json::from_slice::<Record>(&bytes) {
            r.old_terminal_server = None;
            if let Ok(bytes) = serde_json::to_string(&r) {
                let _ = crate::config::write_atomic(&record_file(home), &bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }
    fn proc(pid: i32, ppid: i32, started: u64, command: &str) -> Proc {
        Proc { pid, ppid, started: at(started), command: command.into() }
    }

    #[test]
    fn elapsed_times_from_ps() {
        assert_eq!(parse_etime("47:41"), Some(Duration::from_secs(47 * 60 + 41)));
        assert_eq!(parse_etime("01:02:03"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_etime("9-00:00:01"), Some(Duration::from_secs(9 * 86_400 + 1)));
        assert_eq!(parse_etime("x"), None);
        let p = parse_ps_line("57724     1 01:00 /opt/homebrew/bin/tmux -L bca-app new-session", at(1000)).unwrap();
        assert_eq!((p.pid, p.ppid, p.started), (57724, 1, at(940)));
        assert_eq!(p.command, "/opt/homebrew/bin/tmux -L bca-app new-session");
    }

    // The leftovers found on 11-29, in the four batches it took by hand.
    fn leftovers() -> Vec<Proc> {
        vec![
            proc(10, 1, 100, "/opt/homebrew/bin/tmux -L bca-app new-session -d"),
            proc(11, 1, 200, "/Users/u/.bca/remote/bin/bca-remote serve --port 3842"),
            proc(12, 1, 300, "node /Users/u/.bca/browser/runtime/node_modules/playwright/cli.js run-server"),
            proc(13, 1, 400, "node /Users/u/.bca/browser/browser.cjs serve"),
            // Started the same day, before the install: the filter "before today" missed it.
            proc(14, 1, 900, "node /Users/u/.bca/browser/runtime/node_modules/playwright/daemon"),
            // Chrome's extension host, and a chat's own child: never touched.
            proc(15, 44555, 100, "node /Users/u/.bca/browser-component/runtime/native-host.mjs chrome-extension://x"),
            proc(16, 10, 100, "/Users/u/.bca/remote/bin/bca-remote mcp"),
            proc(17, 1, 500, "/Users/u/Applications/BC Agents Computer Use.app/Contents/MacOS/bca-computer-use-macos --agent /tmp/x"),
            // Another vendor's helper with a similar name: not ours.
            proc(18, 1, 100, "/Applications/Orca.app/Contents/Resources/Orca Computer Use.app/Contents/MacOS/orca-computer-use-macos"),
        ]
    }

    #[test]
    fn with_no_record_everything_from_before_the_install_is_handled_at_once() {
        let p = plan(&leftovers(), None, at(1000), Some(10), false);
        assert_eq!(p, Plan { stop: vec![12, 13, 14, 17], restart_remote: true, old_terminal_server: true });
    }

    #[test]
    fn with_no_record_what_started_after_the_install_is_this_build() {
        let p = plan(&leftovers(), None, at(50), Some(10), false);
        assert_eq!(p, Plan::default());
    }

    #[test]
    fn the_same_signature_touches_nothing() {
        assert_eq!(plan(&leftovers(), Some(false), at(1000), Some(10), false), Plan::default());
        // …but a terminal server already reported as old stays reported until it is replaced.
        assert!(plan(&leftovers(), Some(false), at(1000), Some(10), true).old_terminal_server);
    }

    #[test]
    fn a_known_change_makes_running_helpers_stale_even_after_the_install_time() {
        let p = plan(&leftovers(), Some(true), at(0), Some(10), false);
        assert_eq!(p.stop, vec![12, 13, 14, 17]);
        assert!(p.restart_remote && p.old_terminal_server);
    }

    #[test]
    fn bundle_from_executable() {
        assert_eq!(bundle_of(Path::new("/A/BC Agents.app/Contents/MacOS/bca-app")), Some(PathBuf::from("/A/BC Agents.app")));
        assert_eq!(bundle_of(Path::new("/target/debug/bca-app")), None);
    }
}
