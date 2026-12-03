//! Memory (#285): what each conversation's process tree takes, and how tight the Mac is. Shared by `bca status`
//! and the desktop app's process monitor, so both show the same numbers.
//!
//! A conversation's memory is summed over its pane's whole process tree (the agent plus the node, MCP servers,
//! shells and browsers it started), from one `ps` listing per refresh. On macOS each process counts its physical
//! footprint, the "Memory" column of Activity Monitor, which keeps counting what was compressed or swapped out; a
//! process whose footprint cannot be read (or another system) counts its `ps` RSS instead.
//!
//! The Mac's side is three sysctls, no subprocess: the kernel's pressure level (`kern.memorystatus_vm_pressure_level`:
//! 1 normal, 2 warning, 4 critical; macOS's "out of application memory" dialog comes at critical), swap
//! (`vm.swapusage`) and RAM (`hw.memsize`).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// One `ps -axo pid=,ppid=,rss=,pcpu=` listing.
#[derive(Default, Debug)]
pub struct Procs {
    kids: HashMap<i32, Vec<i32>>,
    /// RSS in bytes (`ps` reports KiB).
    rss: HashMap<i32, u64>,
    cpu: HashMap<i32, f32>,
}

/// What one process tree takes.
#[derive(Serialize, Deserialize, Debug, Default, Clone, Copy, PartialEq)]
pub struct Usage {
    pub bytes: u64,
    /// Processes in the tree (the root included).
    pub processes: usize,
    /// `ps` %CPU summed over the tree: 100 is one core busy.
    pub cpu: f32,
}

impl Procs {
    /// Parses `ps -axo pid=,ppid=,rss=,pcpu=`; lines that do not parse are skipped. RSS and CPU may be missing.
    pub fn parse(ps: &str) -> Procs {
        let mut procs = Procs::default();
        for line in ps.lines() {
            let mut it = line.split_whitespace();
            let (Some(pid), Some(ppid)) = (it.next().and_then(|w| w.parse().ok()), it.next().and_then(|w| w.parse::<i32>().ok())) else {
                continue;
            };
            procs.kids.entry(ppid).or_default().push(pid);
            if let Some(kib) = it.next().and_then(|w| w.parse::<u64>().ok()) {
                procs.rss.insert(pid, kib * 1024);
            }
            if let Some(c) = it.next().and_then(|w| w.parse::<f32>().ok()) {
                procs.cpu.insert(pid, c);
            }
        }
        procs
    }

    /// Lists every process once. Empty when `ps` could not run.
    pub fn snapshot() -> Procs {
        if cfg!(windows) {
            // Windows: one Toolhelp snapshot with each process's private bytes and CPU time
            // (`platform::process_table`). CPU % is the CPU time used since the previous snapshot, as `ps` reports it.
            let now = std::time::Instant::now();
            let mut guard = LAST_CPU.lock().unwrap_or_else(|e| e.into_inner());
            let last = guard.get_or_insert_with(HashMap::new);
            let mut procs = Procs::default();
            let mut seen = HashMap::new();
            for p in crate::platform::process_table() {
                let (pid, ppid) = (p.pid as i32, p.ppid as i32);
                procs.kids.entry(ppid).or_default().push(pid);
                procs.rss.insert(pid, p.memory.unwrap_or(0));
                if let Some(ticks) = p.cpu_time {
                    if let Some(cpu) = last.get(&p.pid).and_then(|&(before, at)| cpu_percent(before, ticks, now.duration_since(at))) {
                        procs.cpu.insert(pid, cpu);
                    }
                    seen.insert(p.pid, (ticks, now));
                }
            }
            *last = seen;
            return procs;
        }
        let out = crate::platform::command("ps").args(["-axo", "pid=,ppid=,rss=,pcpu="]).output();
        Procs::parse(&out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default())
    }

    pub fn contains(&self, pid: i32) -> bool {
        self.rss.contains_key(&pid) || self.cpu.contains_key(&pid)
    }

    /// `root` and everything under it, each once. `ps` is not one consistent snapshot (a pid can be reused while it
    /// runs) and lists `kernel_task` as its own parent, so the parent links can loop.
    pub fn tree(&self, root: i32) -> Vec<i32> {
        let mut all = vec![root];
        let mut seen = HashSet::from([root]);
        let mut i = 0;
        while i < all.len() {
            if let Some(k) = self.kids.get(&all[i]) {
                all.extend(k.iter().copied().filter(|pid| seen.insert(*pid)));
            }
            i += 1;
        }
        all
    }

    /// Adds up `pids`, each counted by `footprint` when it answers and by its RSS otherwise. A pid `ps` did not
    /// list (gone since) counts nothing.
    pub fn sum(&self, pids: &[i32], footprint: impl Fn(i32) -> Option<u64>) -> Usage {
        let listed: Vec<i32> = pids.iter().copied().filter(|p| self.contains(*p)).collect();
        Usage {
            bytes: listed.iter().map(|&p| footprint(p).unwrap_or_else(|| self.rss.get(&p).copied().unwrap_or(0))).sum(),
            processes: listed.len(),
            cpu: listed.iter().filter_map(|p| self.cpu.get(p)).sum(),
        }
    }

    /// The tree under `root`, measured as Activity Monitor would.
    pub fn usage(&self, root: i32) -> Usage {
        self.sum(&self.tree(root), footprint)
    }

    /// `usage`, or `None` when the listing does not have `root` (a pane started after it was taken, or gone): no
    /// figure rather than 0 MB.
    pub fn measure(&self, root: i32) -> Option<Usage> {
        self.contains(root).then(|| self.usage(root))
    }
}

/// Windows: each process's CPU time (100 ns ticks) at the previous snapshot, for its CPU %.
static LAST_CPU: std::sync::Mutex<Option<HashMap<u32, (u64, std::time::Instant)>>> = std::sync::Mutex::new(None);

/// `ps`'s %CPU from two readings of a process's CPU time (100 ns ticks) `elapsed` apart: 100 is one core busy.
/// `None` when no time passed or the count went back (the pid now names another process).
pub fn cpu_percent(before: u64, now: u64, elapsed: std::time::Duration) -> Option<f32> {
    let wall = elapsed.as_secs_f64();
    (now >= before && wall > 0.0).then(|| ((now - before) as f64 / 10_000_000.0 / wall * 100.0) as f32)
}

/// Activity Monitor's "Memory" for one process; `None` when it is gone, not ours to read, or not on macOS.
#[cfg(target_os = "macos")]
pub fn footprint(pid: i32) -> Option<u64> {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a rusage_info_v2, the struct the RUSAGE_INFO_V2 flavor fills.
    let rc = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, &mut info as *mut _ as *mut libc::rusage_info_t) };
    (rc == 0).then_some(info.ri_phys_footprint)
}

#[cfg(not(target_os = "macos"))]
pub fn footprint(_pid: i32) -> Option<u64> {
    None
}

/// The kernel's judgement of memory pressure.
#[derive(Serialize, Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

impl Pressure {
    /// `kern.memorystatus_vm_pressure_level`: 1 normal, 2 warning, 4 critical. Anything else (0 when the kernel has
    /// not decided, or a level added later) is read by its size, so an unknown higher level is not taken as normal.
    pub fn from_level(level: u64) -> Pressure {
        match level {
            4.. => Pressure::Critical,
            2..=3 => Pressure::Warning,
            _ => Pressure::Normal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Pressure::Normal => "normal",
            Pressure::Warning => "tight",
            Pressure::Critical => "critical",
        }
    }
}

/// The Mac's memory as a whole.
#[derive(Serialize, Debug, Default, Clone, Copy, PartialEq)]
pub struct Host {
    pub pressure: Pressure,
    /// The raw level the pressure was read from (1, 2, 4).
    pub pressure_level: u32,
    /// RAM, bytes.
    pub total: u64,
    /// 100 minus the kernel's free-memory percentage (`kern.memorystatus_level`).
    pub used_percent: u32,
    pub swap_used: u64,
    pub swap_total: u64,
}

impl Host {
    /// From the sysctls' values; a missing one reads as nothing known (normal pressure, nothing used).
    pub fn from_sysctls(level: Option<u64>, total: Option<u64>, free_percent: Option<u64>, swap: Option<(u64, u64)>) -> Host {
        let level = level.unwrap_or(1);
        let (swap_used, swap_total) = swap.unwrap_or((0, 0));
        Host {
            pressure: Pressure::from_level(level),
            pressure_level: level.min(u32::MAX as u64) as u32,
            total: total.unwrap_or(0),
            used_percent: 100 - free_percent.unwrap_or(100).min(100) as u32,
            swap_used,
            swap_total,
        }
    }

    /// Reads the sysctls (no subprocess, a few microseconds).
    #[cfg(not(windows))]
    pub fn read() -> Host {
        Host::from_sysctls(sysctl_u64("kern.memorystatus_vm_pressure_level"), sysctl_u64("hw.memsize"), sysctl_u64("kern.memorystatus_level"), swap_usage())
    }

    /// Windows: `GlobalMemoryStatusEx`. Its memory load stands in for macOS's pressure levels (80% or more is tight,
    /// 90% or more critical), and the page file beyond RAM for swap.
    #[cfg(windows)]
    pub fn read() -> Host {
        #[repr(C)]
        #[derive(Default)]
        struct MemoryStatusEx {
            length: u32,
            load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page_file: u64,
            avail_page_file: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended_virtual: u64,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
        }
        let mut m = MemoryStatusEx { length: std::mem::size_of::<MemoryStatusEx>() as u32, ..Default::default() };
        // SAFETY: `m` is ours with its length set, as the API requires.
        if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
            return Host::from_sysctls(None, None, None, None);
        }
        let level = match m.load { l if l >= 90 => 4, l if l >= 80 => 2, _ => 1 };
        let committed = m.total_page_file.saturating_sub(m.avail_page_file);
        let in_ram = m.total_phys.saturating_sub(m.avail_phys);
        let swap_total = m.total_page_file.saturating_sub(m.total_phys);
        let swap = (swap_total > 0).then(|| (committed.saturating_sub(in_ram).min(swap_total), swap_total));
        Host::from_sysctls(Some(level), Some(m.total_phys), Some(100 - u64::from(m.load.min(100))), swap)
    }

    /// One line for `bca status`: "Mac memory tight: 70% of 24.0 GB in use, swap 5.7 of 7.0 GB" ("PC memory" on
    /// Windows, where swap is the page file beyond RAM).
    pub fn summary(&self) -> String {
        let swap = if self.swap_total > 0 {
            format!(", swap {} of {}", format_bytes(self.swap_used), format_bytes(self.swap_total))
        } else {
            String::new()
        };
        let (level, total, used) = (self.pressure.label(), format_bytes(self.total), self.used_percent);
        let machine = if cfg!(windows) { "PC" } else { "Mac" };
        format!("{machine} memory {level}: {used}% of {total} in use{swap}")
    }
}

#[cfg(target_os = "macos")]
fn sysctl_raw(name: &str, buf: &mut [u8]) -> Option<usize> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut len = buf.len();
    // SAFETY: `buf` holds `len` bytes; the kernel writes at most `len` and updates it.
    let rc = unsafe { libc::sysctlbyname(cname.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    (rc == 0).then_some(len)
}

/// A 4- or 8-byte integer sysctl.
#[cfg(target_os = "macos")]
pub fn sysctl_u64(name: &str) -> Option<u64> {
    let mut buf = [0u8; 8];
    match sysctl_raw(name, &mut buf)? {
        4 => Some(u32::from_ne_bytes(buf[..4].try_into().ok()?) as u64),
        8 => Some(u64::from_ne_bytes(buf)),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn sysctl_u64(_name: &str) -> Option<u64> {
    None
}

/// `(used, total)` swap in bytes.
#[cfg(target_os = "macos")]
fn swap_usage() -> Option<(u64, u64)> {
    let mut buf = [0u8; std::mem::size_of::<libc::xsw_usage>()];
    if sysctl_raw("vm.swapusage", &mut buf)? != buf.len() {
        return None;
    }
    // SAFETY: the kernel filled all of `buf` with an xsw_usage; read unaligned since `buf` is bytes.
    let usage: libc::xsw_usage = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
    Some((usage.xsu_used, usage.xsu_total))
}

#[cfg(not(target_os = "macos"))]
fn swap_usage() -> Option<(u64, u64)> {
    None
}

/// Binary units, as Activity Monitor counts them: "1.5 GB", "480 MB"; four-digit MB read as GB.
pub fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1000.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{} MB", mb.round() as u64) }
}

/// When to warn that memory is running out: once when pressure reaches warning, and again only after it has been
/// back to normal for `REARM_SECS` without a break. A Mac hovering at the edge (warning, normal for a minute,
/// warning again) is told once, not every time it crosses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarnGate {
    armed: bool,
    /// Since when pressure has been normal, while disarmed.
    normal_since: Option<u64>,
}

impl Default for WarnGate {
    fn default() -> Self {
        WarnGate { armed: true, normal_since: None }
    }
}

impl WarnGate {
    /// How long pressure has to stay normal before another warning may go out.
    pub const REARM_SECS: u64 = 10 * 60;

    /// Records the pressure seen at `now` (Unix seconds); true when this is the moment to warn.
    pub fn observe(&mut self, pressure: Pressure, now: u64) -> bool {
        if pressure >= Pressure::Warning {
            self.normal_since = None;
            return std::mem::replace(&mut self.armed, false);
        }
        if !self.armed {
            let since = *self.normal_since.get_or_insert(now);
            if now.saturating_sub(since) >= Self::REARM_SECS {
                self.armed = true;
                self.normal_since = None;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_the_root_and_everything_under_it_and_adds_up() {
        let procs = Procs::parse("  1     0   100   0.0\n 10     1  2048  12.5\n 11    10  1024   0.3\n 12    10     0   0.0\n 13    11  4096 101.0\n 20     1  9999   0.0\nbad line\n");
        let mut t = procs.tree(10);
        t.sort();
        assert_eq!(t, [10, 11, 12, 13]);
        // RSS when no footprint answers: (2048 + 1024 + 0 + 4096) KiB.
        let u = procs.sum(&t, |_| None);
        assert_eq!(u.bytes, 7168 * 1024);
        assert_eq!(u.processes, 4);
        assert!((u.cpu - 113.8).abs() < 0.01, "{}", u.cpu);
        // A footprint replaces RSS for the processes it answers for.
        assert_eq!(procs.sum(&t, |p| (p == 13).then_some(1)).bytes, (2048 + 1024) * 1024 + 1);
        // A pane whose process is gone since the listing counts nothing, and is not measured at all.
        assert_eq!(procs.sum(&procs.tree(99), |_| Some(5)), Usage::default());
        assert_eq!(procs.measure(99), None);
        assert_eq!(procs.measure(13).map(|u| u.processes), Some(1));
    }

    #[test]
    fn looping_parent_links_end_and_list_each_process_once() {
        // kernel_task is its own parent; 30 and 31 name each other after a pid was reused mid-listing.
        let procs = Procs::parse("  0     0  1 0.0\n  1     0  1 0.0\n 30    31  1 0.0\n 31    30  1 0.0\n 32    31  1 0.0\n 32    30  1 0.0\n");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send((procs.tree(0), procs.tree(30)));
        });
        let (mut a, mut b) = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("tree never finished on a loop");
        a.sort();
        b.sort();
        assert_eq!(a, [0, 1]);
        assert_eq!(b, [30, 31, 32]);
    }

    #[test]
    fn pressure_levels_read_as_the_kernel_means_them() {
        assert_eq!(Pressure::from_level(1), Pressure::Normal);
        assert_eq!(Pressure::from_level(2), Pressure::Warning);
        assert_eq!(Pressure::from_level(4), Pressure::Critical);
        assert_eq!(Pressure::from_level(0), Pressure::Normal);
        assert_eq!(Pressure::from_level(3), Pressure::Warning);
        assert_eq!(Pressure::from_level(8), Pressure::Critical);
        assert!(Pressure::Critical > Pressure::Warning && Pressure::Warning > Pressure::Normal);
        assert_eq!(serde_json::to_value(Pressure::Warning).unwrap(), "warning");
    }

    #[test]
    fn host_figures_from_the_sysctls() {
        let gb = 1u64 << 30;
        let h = Host::from_sysctls(Some(2), Some(24 * gb), Some(30), Some((5 * gb + gb / 2, 7 * gb)));
        assert_eq!(h.pressure, Pressure::Warning);
        assert_eq!(h.pressure_level, 2);
        assert_eq!(h.used_percent, 70);
        let machine = if cfg!(windows) { "PC" } else { "Mac" };
        assert_eq!(h.summary(), format!("{machine} memory tight: 70% of 24.0 GB in use, swap 5.5 GB of 7.0 GB"));
        let unknown = Host::from_sysctls(None, None, None, None);
        assert_eq!((unknown.pressure, unknown.used_percent, unknown.swap_total), (Pressure::Normal, 0, 0));
        assert_eq!(Host::from_sysctls(Some(1), Some(gb), Some(250), None).used_percent, 0);
    }

    #[test]
    fn warns_once_and_again_only_after_a_long_enough_calm() {
        use Pressure::*;
        let mut g = WarnGate::default();
        assert!(!g.observe(Normal, 0));
        assert!(g.observe(Warning, 10), "first time at warning");
        assert!(!g.observe(Warning, 15));
        assert!(!g.observe(Critical, 20), "worse, but already told");
        // Back to normal for a while, but not long enough, then tight again: no second warning.
        assert!(!g.observe(Normal, 30));
        assert!(!g.observe(Normal, 30 + WarnGate::REARM_SECS - 1));
        assert!(!g.observe(Warning, 30 + WarnGate::REARM_SECS));
        // The calm counts from its own start: the earlier normal stretch does not carry over.
        let t = 1000;
        assert!(!g.observe(Normal, t));
        assert!(!g.observe(Normal, t + WarnGate::REARM_SECS / 2));
        assert!(!g.observe(Normal, t + WarnGate::REARM_SECS));
        assert!(g.observe(Critical, t + WarnGate::REARM_SECS + 5), "after a full calm a new warning goes out");
    }

    #[test]
    fn bytes_read_like_activity_monitor() {
        assert_eq!(format_bytes(480 * 1024 * 1024), "480 MB");
        assert_eq!(format_bytes(1001 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_bytes(3 * (1 << 30) / 2), "1.5 GB");
    }

    #[test]
    fn cpu_is_the_time_used_over_the_time_passed() {
        use std::time::Duration;
        // Half a second of CPU (5,000,000 ticks of 100 ns) in one second: half a core.
        assert_eq!(cpu_percent(10, 5_000_010, Duration::from_secs(1)), Some(50.0));
        assert_eq!(cpu_percent(0, 40_000_000, Duration::from_secs(2)), Some(200.0), "two cores");
        assert_eq!(cpu_percent(500, 100, Duration::from_secs(1)), None, "a reused pid counts back");
        assert_eq!(cpu_percent(0, 1, Duration::ZERO), None);
    }

    #[test]
    fn this_mac_answers() {
        let procs = Procs::snapshot();
        let me = std::process::id() as i32;
        assert!(procs.contains(me), "the listing has this test");
        assert!(procs.usage(me).bytes > 1_000_000);
        if cfg!(windows) {
            // A second snapshot has a CPU % for this process, from the time it used in between.
            let burn = std::time::Instant::now();
            while burn.elapsed() < std::time::Duration::from_millis(50) {}
            assert!(Procs::snapshot().usage(me).cpu > 0.0);
            let h = Host::read();
            assert!(h.total > 1 << 30 && h.used_percent <= 100);
        }
        if cfg!(target_os = "macos") {
            assert!(footprint(me).unwrap() > 1_000_000);
            assert_eq!(footprint(-1), None);
            let h = Host::read();
            assert!(h.total > 1 << 30);
            assert!(h.pressure_level >= 1);
            assert!(h.swap_used <= h.swap_total);
        }
    }
}
