//! Steamcup's lid safety and crash recovery, owned by BC Agents' session.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Stop { Hot, LowBattery }

#[derive(Clone, Copy, Serialize)]
pub struct Health { pub thermal: u8, pub on_battery: bool, pub percent: u8 }

impl Health {
    fn stop(self) -> Option<Stop> {
        if self.thermal >= 2 { Some(Stop::Hot) }
        else if self.on_battery && self.percent <= 10 { Some(Stop::LowBattery) }
        else { None }
    }
    fn may_resume(self, stop: Stop) -> bool {
        self.stop().is_none() && match stop {
            Stop::Hot => self.thermal == 0,
            Stop::LowBattery => !self.on_battery,
        }
    }
}

#[derive(Serialize)]
pub struct Observation { pub disabled: bool, pub health: Health }

// Only native effects are replaced in tests; ownership and recovery use real files.
pub trait Platform: Send + Sync {
    fn observe(&self) -> Result<Observation, String>;
    fn switch(&self, disabled: bool) -> Result<(), String>;
    fn recovery(&self, enabled: bool, record: &Path) -> Result<(), String>;
    fn ready(&self) -> bool;
    fn authorize(&self) -> Result<(), String>;
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Status {
    pub enabled: bool,
    pub active: bool,
    pub ready: bool,
    pub paused: Option<Stop>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record { pub pid: u32, pub until: Option<u64>, pub active: bool }

pub struct Lid { pub status: Status, file: PathBuf, pub platform: std::sync::Arc<dyn Platform> }

impl Lid {
    pub fn new(file: PathBuf, platform: std::sync::Arc<dyn Platform>) -> Self {
        let ready = platform.ready();
        Self { status: Status { ready, ..Status::default() }, file, platform }
    }
    pub fn set_enabled(&mut self, enabled: bool, until: Option<u64>) -> Result<(), String> {
        if enabled {
            self.begin(until)?;
        } else {
            self.stop()?;
            self.status.enabled = false;
            self.platform.recovery(false, &self.file)?;
        }
        self.status.enabled = enabled;
        self.status.error = None;
        Ok(())
    }

    pub fn begin(&mut self, until: Option<u64>) -> Result<(), String> {
        self.status.ready = self.platform.ready();
        if !self.status.ready { return Err("Running with the lid closed needs a one-time permission; allow it in the cup menu, then turn it on".into()); }
        let observation = self.platform.observe()?;
        if observation.disabled && !self.status.active {
            return Err("Another program or setting already keeps this computer running with the lid closed; turn that off, then try again".into());
        }
        if let Some(stop) = observation.health.stop() {
            self.stop()?;
            self.status.paused = Some(stop);
            return Ok(());
        }
        self.platform.recovery(true, &self.file)?;
        self.write_record(true, until)?;
        // Record ownership before pmset: a crash or an uncertain command result must still recover.
        self.status.active = true;
        self.status.enabled = true;
        self.platform.switch(true)?;
        self.status.paused = None;
        self.status.error = None;
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        if self.status.active {
            self.platform.switch(false).map_err(|e| format!("Lid-closed sleep is not restored yet: {e}. {RESTORE_BY_HAND}"))?;
            self.write_record(false, None)?;
            self.status.active = false;
        }
        self.status.paused = None;
        self.status.error = None;
        Ok(())
    }

    pub fn tick(&mut self, until: Option<u64>) -> Result<(), String> {
        if !self.status.enabled { return Ok(()); }
        let observation = match observe_with_retry(&self.file, &*self.platform) {
            Ok(o) => o,
            Err(e) => {
                diagnostic(&self.file, &serde_json::json!({"at": crate::power::now_millis(), "event": "session_read_failed", "phase": "requested", "owner_pid": std::process::id(), "error": e}));
                self.stop()?;
                return Err(e);
            }
        };
        if self.status.active {
            if let Some(stop) = observation.health.stop() {
                diagnostic(&self.file, &serde_json::json!({"at": crate::power::now_millis(), "event": "session_safety", "reason": stop, "owner_pid": std::process::id(), "observation": observation}));
                self.stop()?;
                self.status.paused = Some(stop);
            } else if !observation.disabled {
                if until.is_some_and(|end| crate::power::now_millis() >= end) { return self.stop(); }
                // UU Remote periodically clears this global setting. Keep our still-active
                // session's choice; stopped/expired sessions and safety pauses must not repair it.
                let mut note = serde_json::json!({"at": crate::power::now_millis(), "event": "external_reset", "phase": "requested", "owner_pid": std::process::id(), "until": until, "observation": observation});
                diagnostic(&self.file, &note);
                if let Err(error) = self.platform.switch(true) {
                    note["phase"] = "failed".into();
                    note["error"] = error.clone().into();
                    diagnostic(&self.file, &note);
                    return Err(format!("Another program overwrote the lid setting and it could not be restored: {error}"));
                }
                note["phase"] = "applied".into();
                diagnostic(&self.file, &note);
                self.status.error = None;
            }
        } else if self.status.paused.is_some_and(|stop| observation.health.may_resume(stop)) {
            self.begin(until)?;
        }
        Ok(())
    }

    /// Removes the recovery job while keeping lid mode on for the next hold (quitting, with lid sleep restored).
    pub fn retire_recovery(&self) -> Result<(), String> {
        if self.status.active { return Err("The lid hold is still active; its recovery job stays".into()); }
        self.platform.recovery(false, &self.file)
    }

    pub fn deadline(&mut self, until: Option<u64>) -> Result<(), String> {
        if self.status.active { self.write_record(true, until)?; }
        Ok(())
    }

    fn write_record(&self, active: bool, until: Option<u64>) -> Result<(), String> {
        let record = Record { pid: std::process::id(), active, until };
        crate::config::write_atomic(&self.file, &serde_json::to_string(&record).map_err(|e| e.to_string())?)
    }

}

/// What the user can do when the lid setting could not be put back.
#[cfg(not(windows))]
const RESTORE_BY_HAND: &str = "You can run sudo pmset -a disablesleep 0 in Terminal";
#[cfg(windows)]
const RESTORE_BY_HAND: &str = "Set \"When I close the lid\" back in Control Panel > Power Options > Choose what closing the lid does";

fn needs_recovery(record: &Record, alive: bool, health: Health, now: u64) -> bool {
    record.active && (!alive || health.stop().is_some() || record.until.is_some_and(|end| now >= end))
}

#[cfg(not(windows))]
pub struct System { home: PathBuf, service: String }

#[cfg(not(windows))]
impl System {
    pub fn new(home: &Path) -> Self {
        #[cfg(target_os = "macos")]
        let bundle = objc2_foundation::NSBundle::mainBundle().bundleIdentifier().map(|s| s.to_string());
        #[cfg(not(target_os = "macos"))]
        let bundle: Option<String> = None;
        Self { home: home.to_path_buf(), service: format!("{}.power.recovery", bundle.as_deref().unwrap_or("eu.bmlabs.bcagents")) }
    }

    fn disabled() -> Result<bool, String> {
        let out = run("/usr/bin/pmset", &["-g"], true)?;
        Ok(out.lines().any(|line| {
            let mut p = line.split_whitespace();
            p.next() == Some("SleepDisabled") && p.next() == Some("1")
        }))
    }

    fn service_path(&self) -> PathBuf {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/LaunchAgents").join(format!("{}.plist", self.service))
    }

    fn service_target(&self) -> String { format!("gui/{}/{}", bca::platform::user_id(), self.service) }
}

#[cfg(not(windows))]
impl Platform for System {
    fn observe(&self) -> Result<Observation, String> {
        #[cfg(target_os = "macos")]
        let thermal = objc2_foundation::NSProcessInfo::processInfo().thermalState().0 as u8;
        #[cfg(not(target_os = "macos"))]
        let thermal = 0;
        let battery = run("/usr/bin/pmset", &["-g", "batt"], true)?;
        let on_battery = battery.contains("'Battery Power'");
        let percent = battery.split_whitespace().find_map(|s| s.strip_suffix("%;").and_then(|s| s.parse::<u8>().ok()));
        if on_battery && percent.is_none() { return Err("Could not read the battery level; lid-closed running is paused".into()); }
        Ok(Observation { disabled: Self::disabled()?, health: Health { thermal, on_battery, percent: percent.unwrap_or(100) } })
    }

    fn switch(&self, disabled: bool) -> Result<(), String> {
        run("/usr/bin/sudo", &["-n", "/usr/bin/pmset", "-a", "disablesleep", if disabled { "1" } else { "0" }], true)?;
        if Self::disabled()? != disabled { return Err("macOS did not apply the lid sleep setting; read the status again".into()); }
        if !disabled {
            let lid = run("/usr/sbin/ioreg", &["-r", "-n", "IOPMrootDomain", "-d", "1"], true)?;
            let yes = |key: &str| lid.lines().any(|l| l.trim() == format!("\"{key}\" = Yes"));
            // Restoring the global switch alone does not always sleep an already closed laptop.
            if yes("AppleClamshellState") && yes("AppleClamshellCausesSleep") {
                run("/usr/bin/pmset", &["sleepnow"], true)?;
            }
        }
        Ok(())
    }

    fn recovery(&self, enabled: bool, record: &Path) -> Result<(), String> {
        let target = self.service_target();
        let loaded = run("/bin/launchctl", &["print", &target], true).is_ok();
        let path = self.service_path();
        if !enabled {
            if loaded { run("/bin/launchctl", &["bootout", &target], true)?; }
            if path.exists() { std::fs::remove_file(&path).map_err(|e| format!("Could not remove the lid recovery job: {e}"))?; }
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let plist = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict><key>Label</key><string>{}</string><key>ProgramArguments</key><array><string>{}</string><string>--power-watchdog</string><string>{}</string></array><key>StartInterval</key><integer>60</integer><key>RunAtLoad</key><true/><key>ProcessType</key><string>Background</string></dict></plist>", xml(&self.service), xml(&exe.to_string_lossy()), xml(&record.to_string_lossy()));
        if loaded && std::fs::read_to_string(&path).ok().as_deref() == Some(&plist) { return Ok(()); }
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        crate::config::write_atomic(&path, &plist)?;
        if loaded { run("/bin/launchctl", &["bootout", &target], true)?; }
        let domain = format!("gui/{}", bca::platform::user_id());
        run("/bin/launchctl", &["bootstrap", &domain, &path.to_string_lossy()], true)?;
        run("/bin/launchctl", &["print", &target], true).map_err(|_| "The lid recovery job did not start; allow BC Agents' background item, then try again".to_string())?;
        Ok(())
    }

    fn ready(&self) -> bool {
        ["1", "0"].iter().all(|value| run("/usr/bin/sudo", &["-n", "-l", "/usr/bin/pmset", "-a", "disablesleep", value], true).is_ok())
    }

    fn authorize(&self) -> Result<(), String> {
        // Older versions left the script here; it is no longer read or run.
        let _ = std::fs::remove_file(self.home.join("setup-lid-mode.sh"));
        let user = run("/usr/bin/id", &["-un"], true)?;
        let args = authorize_args(SETUP_SCRIPT, user.trim());
        run("/usr/bin/osascript", &args.iter().map(String::as_str).collect::<Vec<_>>(), false)?;
        Ok(())
    }
}

#[cfg_attr(windows, allow(dead_code))]
const SETUP_SCRIPT: &str = include_str!("setup-lid-mode.sh");

/// The osascript arguments that run `script` as root for `user`.
/// The script text itself goes to `zsh -c`, so no file another process could change while
/// the administrator prompt waits is executed. Both values reach AppleScript through
/// `on run argv` and are shell-quoted by AppleScript's `quoted form of`, never spliced into source.
#[cfg_attr(windows, allow(dead_code))]
fn authorize_args(script: &str, user: &str) -> Vec<String> {
    [
        "-e", "on run argv",
        "-e", r#"do shell script "/bin/zsh -c " & quoted form of (item 1 of argv) & " setup-lid-mode.sh " & quoted form of (item 2 of argv) with administrator privileges"#,
        "-e", "end run",
        script, user,
    ].into_iter().map(String::from).collect()
}

/// A recorded owner PID that can safely be probed with `kill(pid, 0)`.
/// Values that don't fit a positive PID (wrapping to negative would address process groups,
/// and -1 every process) or name the kernel/launchd are not an owner.
fn owner_pid(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|&p| p > 1)
}

#[cfg_attr(windows, allow(dead_code))]
fn xml(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;") }

#[cfg_attr(windows, allow(dead_code))]
fn run(program: &str, args: &[&str], bounded: bool) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut command = bca::platform::command(program);
    command.args(args).env("LANG", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    { use std::os::unix::process::CommandExt; command.process_group(0); }
    let mut child = command.spawn().map_err(|e| format!("Could not run {program}: {e}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let output = std::thread::spawn(move || { let mut b = Vec::new(); stdout.read_to_end(&mut b).map(|_| b) });
    let errors = std::thread::spawn(move || { let mut b = Vec::new(); stderr.read_to_end(&mut b).map(|_| b) });
    let started = std::time::Instant::now();
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if !bounded || started.elapsed() < std::time::Duration::from_secs(5) => std::thread::sleep(std::time::Duration::from_millis(25)),
            Ok(None) => { bca::platform::kill_group_pid(child.id()); let _ = child.wait(); break Err(format!("{program} {} timed out; read the lid status again", args.join(" "))); }
            Err(e) => { bca::platform::kill_group_pid(child.id()); let _ = child.wait(); break Err(e.to_string()); }
        }
    };
    let out = output.join().map_err(|_| "Could not read the system output")?.map_err(|e| e.to_string())?;
    let err = errors.join().map_err(|_| "Could not read the system errors")?.map_err(|e| e.to_string())?;
    let status = result?;
    if !status.success() {
        let detail = String::from_utf8_lossy(if err.is_empty() { &out } else { &err });
        return Err(format!("{program} did not finish: {}", detail.trim()));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(windows)]
pub use win::System;

/// Windows: the lid-close action of the active power plan (Control Panel > Power Options > "When I close the lid"),
/// set to Do nothing on battery and plugged in while lid mode holds, then put back to exactly what it was. It is read
/// and written through powrprof (powercfg's output is translated, so it is not parsed). The values found before are
/// kept in `power-lid-previous.json` until restored, so a crash or a restart restores them too. A Task Scheduler job
/// runs `--power-watchdog` every minute while the hold is on, as the launchd job does on macOS. Changing the plan the
/// user runs needs no administrator, so there is nothing to authorize.
#[cfg(windows)]
mod win {
    use super::{Health, Observation, Platform};
    use std::path::{Path, PathBuf};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid(u32, u16, u16, [u8; 8]);
    /// GUID_SYSTEM_BUTTON_SUBGROUP and GUID_LIDCLOSE_ACTION.
    const BUTTONS: Guid = Guid(0x4f97_1e89, 0xeebd, 0x4455, [0xa8, 0xde, 0x9e, 0x59, 0x04, 0x0e, 0x73, 0x47]);
    const LID_ACTION: Guid = Guid(0x5ca8_3367, 0x6e45, 0x459f, [0xa2, 0x7b, 0x47, 0x6b, 0x1d, 0x01, 0xc9, 0x36]);
    /// The lid-close action "Do nothing".
    pub(super) const NOTHING: u32 = 0;
    /// "Sleep", Windows' default, for a restore that lost what was there before.
    const SLEEP: u32 = 1;

    #[repr(C)]
    #[derive(Default)]
    struct PowerStatus {
        ac_line: u8,
        battery_flag: u8,
        percent: u8,
        saver: u8,
        life: u32,
        full_life: u32,
    }

    #[link(name = "powrprof")]
    unsafe extern "system" {
        fn PowerGetActiveScheme(root: *mut core::ffi::c_void, scheme: *mut *mut Guid) -> u32;
        fn PowerReadACValueIndex(root: *mut core::ffi::c_void, scheme: *const Guid, group: *const Guid, setting: *const Guid, value: *mut u32) -> u32;
        fn PowerReadDCValueIndex(root: *mut core::ffi::c_void, scheme: *const Guid, group: *const Guid, setting: *const Guid, value: *mut u32) -> u32;
        fn PowerWriteACValueIndex(root: *mut core::ffi::c_void, scheme: *const Guid, group: *const Guid, setting: *const Guid, value: u32) -> u32;
        fn PowerWriteDCValueIndex(root: *mut core::ffi::c_void, scheme: *const Guid, group: *const Guid, setting: *const Guid, value: u32) -> u32;
        fn PowerSetActiveScheme(root: *mut core::ffi::c_void, scheme: *const Guid) -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32;
    }

    /// The lid action plugged in (`ac`) and on battery (`dc`).
    #[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    pub(super) struct Actions {
        pub ac: u32,
        pub dc: u32,
    }

    fn active_scheme() -> Result<Guid, String> {
        let mut scheme: *mut Guid = std::ptr::null_mut();
        // SAFETY: the API allocates the GUID; it is copied out and freed with LocalFree, as documented.
        unsafe {
            let err = PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme);
            if err != 0 || scheme.is_null() {
                return Err(format!("Could not read the active power plan (error {err})"));
            }
            let guid = *scheme;
            LocalFree(scheme.cast());
            Ok(guid)
        }
    }

    fn read() -> Result<Actions, String> {
        let scheme = active_scheme()?;
        let (mut ac, mut dc) = (0, 0);
        // SAFETY: every pointer is to a local that outlives the call.
        let err = unsafe {
            PowerReadACValueIndex(std::ptr::null_mut(), &scheme, &BUTTONS, &LID_ACTION, &mut ac)
                | PowerReadDCValueIndex(std::ptr::null_mut(), &scheme, &BUTTONS, &LID_ACTION, &mut dc)
        };
        if err != 0 {
            return Err(format!("Could not read what closing the lid does (error {err})"));
        }
        Ok(Actions { ac, dc })
    }

    fn write(actions: Actions) -> Result<(), String> {
        let scheme = active_scheme()?;
        // SAFETY: as in `read`. Setting the plan active again applies the new values at once.
        let err = unsafe {
            PowerWriteACValueIndex(std::ptr::null_mut(), &scheme, &BUTTONS, &LID_ACTION, actions.ac)
                | PowerWriteDCValueIndex(std::ptr::null_mut(), &scheme, &BUTTONS, &LID_ACTION, actions.dc)
                | PowerSetActiveScheme(std::ptr::null_mut(), &scheme)
        };
        if err != 0 {
            return Err(format!("Windows did not change what closing the lid does (error {err})"));
        }
        if read()? != actions {
            return Err("Windows did not apply the lid setting; read the status again".into());
        }
        Ok(())
    }

    /// What to put back when lid mode ends: the values saved when it began, else Sleep for both.
    pub(super) fn restored(saved: Option<Actions>) -> Actions {
        saved.unwrap_or(Actions { ac: SLEEP, dc: SLEEP })
    }

    /// Battery and power from GetSystemPowerStatus (AC line, battery flag, percent). A PC without a battery reads as
    /// plugged in and full. Windows has no thermal state an app can read, so heat never pauses lid mode here.
    pub(super) fn health((ac_line, battery_flag, percent): (u8, u8, u8)) -> Health {
        let no_battery = battery_flag == 128 || percent > 100;
        Health { thermal: 0, on_battery: ac_line == 0 && !no_battery, percent: if no_battery { 100 } else { percent } }
    }

    pub struct System {
        previous: PathBuf,
        task: &'static str,
    }

    impl System {
        pub fn new(home: &Path) -> Self {
            Self { previous: home.join("power-lid-previous.json"), task: "BC Agents lid recovery" }
        }

        fn saved(&self) -> Option<Actions> {
            std::fs::read_to_string(&self.previous).ok().and_then(|t| serde_json::from_str(&t).ok())
        }

        fn schtasks(args: &[&str]) -> Result<(), String> {
            let out = bca::platform::command("schtasks.exe").args(args).output().map_err(|e| format!("Could not run schtasks: {e}"))?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
            }
            Ok(())
        }
    }

    impl Platform for System {
        fn observe(&self) -> Result<Observation, String> {
            let actions = read()?;
            let mut status = PowerStatus::default();
            // SAFETY: `status` is laid out as SYSTEM_POWER_STATUS.
            if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
                return Err("Could not read the battery level; lid-closed running is paused".into());
            }
            Ok(Observation {
                disabled: actions.ac == NOTHING && actions.dc == NOTHING,
                health: health((status.ac_line, status.battery_flag, status.percent)),
            })
        }

        fn switch(&self, disabled: bool) -> Result<(), String> {
            if disabled {
                let now = read()?;
                // Keep the first values found: switching again (after another program reset it) must not save ours.
                if self.saved().is_none() && now != (Actions { ac: NOTHING, dc: NOTHING }) {
                    crate::config::write_atomic(&self.previous, &serde_json::to_string(&now).map_err(|e| e.to_string())?)?;
                }
                return write(Actions { ac: NOTHING, dc: NOTHING });
            }
            write(restored(self.saved()))?;
            let _ = std::fs::remove_file(&self.previous);
            Ok(())
        }

        fn recovery(&self, enabled: bool, record: &Path) -> Result<(), String> {
            let exists = Self::schtasks(&["/Query", "/TN", self.task]).is_ok();
            if !enabled {
                return if exists { Self::schtasks(&["/Delete", "/TN", self.task, "/F"]) } else { Ok(()) };
            }
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let run = format!("\"{}\" --power-watchdog \"{}\"", exe.display(), record.display());
            Self::schtasks(&["/Create", "/F", "/SC", "MINUTE", "/MO", "1", "/TN", self.task, "/TR", &run])
                .map_err(|e| format!("The lid recovery task could not be made: {e}"))
        }

        fn ready(&self) -> bool {
            read().is_ok()
        }

        fn authorize(&self) -> Result<(), String> {
            Ok(())
        }
    }
}

pub fn watchdog(file: &Path) -> Result<(), String> {
    let system = System::new(file.parent().ok_or("The lid recovery path is incomplete")?);
    recover(file, &system)
}

fn diagnostic(file: &Path, value: &serde_json::Value) {
    if let Err(error) = crate::config::write_atomic(&file.with_extension("diagnostic.json"), &value.to_string()) {
        eprintln!("The lid recovery reason was not recorded: {error}");
    }
}

fn observe_with_retry(file: &Path, platform: &dyn Platform) -> Result<Observation, String> {
    match platform.observe() {
        Ok(observation) => Ok(observation),
        Err(first) => {
            // An unreadable sample is not evidence of unsafe heat or an expired hold.
            // Recheck once; persistent failures still take the existing safety path.
            match platform.observe() {
                Ok(observation) => {
                    diagnostic(file, &serde_json::json!({"at": crate::power::now_millis(), "event": "read_recovered", "requester_pid": std::process::id(), "first_error": first}));
                    Ok(observation)
                }
                Err(second) => Err(format!("{first}; checking again also failed: {second}")),
            }
        }
    }
}

pub(crate) fn recover(file: &Path, platform: &dyn Platform) -> Result<(), String> {
    let text = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut record: Record = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if !record.active { return Ok(()); }
    let alive = owner_pid(record.pid).is_some_and(|pid| bca::platform::process_alive(pid as u32));
    let observed = observe_with_retry(file, platform);
    let restore = match &observed {
        Ok(o) => needs_recovery(&record, alive, o.health, crate::power::now_millis()),
        Err(_) => true, // A failed safety read must not leave our global hold enabled.
    };
    if restore {
        // Preserve the actual decision before a closed lid can put the machine to sleep.
        let mut note = serde_json::json!({"at": crate::power::now_millis(), "event": "recovery", "phase": "requested", "owner_pid": record.pid, "requester_pid": std::process::id(), "owner_alive": alive, "until": record.until, "observation": observed});
        diagnostic(file, &note);
        if let Err(error) = platform.switch(false) {
            note["phase"] = "failed".into();
            note["error"] = error.clone().into();
            diagnostic(file, &note);
            return Err(error);
        }
        note["phase"] = "applied".into();
        diagnostic(file, &note);
        // Don't rewrite a running app's record while it may be making another switch.
        // A new app may have taken over (and written its own record) while this ran, e.g. right after a reinstall;
        // only retire the record when it still names the dead owner.
        let current = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<Record>(&t).ok());
        if !alive && current.is_some_and(|c| c.pid == record.pid) {
            record.active = false;
            crate::config::write_atomic(file, &serde_json::to_string(&record).map_err(|e| e.to_string())?)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    const SAFE: Health = Health { thermal: 0, on_battery: false, percent: 80 };

    struct Fake { state: Arc<Mutex<FakeState>> }
    struct FakeState { disabled: bool, health: Health, switches: Vec<bool>, fail_restore: bool, read_failures: u8 }
    impl Platform for Fake {
        fn observe(&self) -> Result<Observation, String> {
            let mut s = self.state.lock().unwrap();
            if s.read_failures > 0 {
                s.read_failures -= 1;
                return Err("Reading the power state failed for now".into());
            }
            Ok(Observation { disabled: s.disabled, health: s.health })
        }
        fn switch(&self, disabled: bool) -> Result<(), String> {
            let mut s = self.state.lock().unwrap();
            s.switches.push(disabled);
            if !disabled && s.fail_restore { return Err("The system refused to restore sleep".into()); }
            s.disabled = disabled;
            Ok(())
        }
        fn recovery(&self, _enabled: bool, _record: &Path) -> Result<(), String> { Ok(()) }
        fn ready(&self) -> bool { true }
        fn authorize(&self) -> Result<(), String> { panic!("tests must never request admin permission") }
    }
    fn fixture(name: &str) -> (Lid, Arc<Mutex<FakeState>>) {
        let home = std::env::temp_dir().join(format!("bca-lid-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let state = Arc::new(Mutex::new(FakeState { disabled: false, health: SAFE, switches: vec![], fail_restore: false, read_failures: 0 }));
        (Lid::new(home.join("lid.json"), Arc::new(Fake { state: state.clone() })), state)
    }

    #[test]
    fn owns_only_its_switch_and_preserves_failed_recovery() {
        let (mut lid, state) = fixture("ownership");
        state.lock().unwrap().disabled = true;
        assert!(lid.set_enabled(true, None).is_err());
        assert!(state.lock().unwrap().switches.is_empty());
        state.lock().unwrap().disabled = false;
        lid.set_enabled(true, Some(500)).unwrap();
        assert!(lid.status.active);
        let record: Record = serde_json::from_str(&std::fs::read_to_string(&lid.file).unwrap()).unwrap();
        assert!(record.active);
        assert_eq!(record.until, Some(500));
        lid.deadline(Some(800)).unwrap();
        let record: Record = serde_json::from_str(&std::fs::read_to_string(&lid.file).unwrap()).unwrap();
        assert_eq!(record.until, Some(800));
        state.lock().unwrap().fail_restore = true;
        assert!(lid.set_enabled(false, None).is_err());
        assert!(lid.status.active);
        state.lock().unwrap().fail_restore = false;
        lid.set_enabled(false, None).unwrap();
        assert!(!lid.status.active);
        assert!(!lid.status.enabled);
        assert!(!state.lock().unwrap().disabled);
    }

    #[test]
    fn pauses_for_heat_and_low_battery_then_resumes_after_recovery() {
        let (mut lid, state) = fixture("safety");
        lid.set_enabled(true, None).unwrap();
        state.lock().unwrap().health = Health { on_battery: true, percent: 10, ..SAFE };
        lid.tick(None).unwrap();
        assert_eq!(lid.status.paused, Some(Stop::LowBattery));
        assert!(!state.lock().unwrap().disabled);
        state.lock().unwrap().health.percent = 11;
        lid.tick(None).unwrap();
        assert!(!lid.status.active);
        state.lock().unwrap().health.on_battery = false;
        lid.tick(None).unwrap();
        assert!(lid.status.active);
        state.lock().unwrap().health.thermal = 2;
        lid.tick(None).unwrap();
        assert_eq!(lid.status.paused, Some(Stop::Hot));
        state.lock().unwrap().health.thermal = 1;
        lid.tick(None).unwrap();
        assert!(!lid.status.active);
        state.lock().unwrap().health.thermal = 0;
        lid.tick(None).unwrap();
        assert!(lid.status.active);
        lid.set_enabled(false, None).unwrap();
    }

    #[test]
    fn a_single_watchdog_read_failure_does_not_restore_a_live_hold() {
        let (mut lid, state) = fixture("watchdog-transient-read");
        lid.set_enabled(true, None).unwrap();
        state.lock().unwrap().read_failures = 1;
        recover(&lid.file, &*lid.platform).unwrap();
        assert!(state.lock().unwrap().disabled);
        assert_eq!(state.lock().unwrap().switches, vec![true]);
        lid.set_enabled(false, None).unwrap();
    }

    #[test]
    fn a_single_session_read_failure_does_not_stop_a_live_hold() {
        let (mut lid, state) = fixture("session-transient-read");
        lid.set_enabled(true, None).unwrap();
        state.lock().unwrap().read_failures = 1;
        lid.tick(None).unwrap();
        assert!(lid.status.active);
        assert!(state.lock().unwrap().disabled);
        assert_eq!(state.lock().unwrap().switches, vec![true]);
        lid.set_enabled(false, None).unwrap();
    }

    #[test]
    fn persistent_read_failure_still_restores_sleep_and_records_the_actual_reason() {
        let (mut lid, state) = fixture("watchdog-persistent-read");
        lid.set_enabled(true, None).unwrap();
        state.lock().unwrap().read_failures = 2;
        recover(&lid.file, &*lid.platform).unwrap();
        assert!(!state.lock().unwrap().disabled);
        assert_eq!(state.lock().unwrap().switches, vec![true, false]);
        let note: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lid.file.with_extension("diagnostic.json")).unwrap()).unwrap();
        assert_eq!(note["phase"], "applied");
        assert_eq!(note["owner_alive"], true);
        assert_eq!(note["owner_pid"], std::process::id());
        assert!(note["observation"]["Err"].as_str().unwrap().contains("checking again also failed"));
        lid.set_enabled(false, None).unwrap();
    }

    #[test]
    fn a_recovered_read_still_repairs_an_owned_hold_reset_elsewhere() {
        let (mut lid, state) = fixture("external-stop-after-read-failure");
        lid.set_enabled(true, None).unwrap();
        {
            let mut s = state.lock().unwrap();
            s.disabled = false;
            s.read_failures = 1;
        }
        lid.tick(None).unwrap();
        assert!(lid.status.active);
        assert!(lid.status.error.is_none());
        assert_eq!(state.lock().unwrap().switches, vec![true, true]);
        lid.set_enabled(false, None).unwrap();
    }

    #[test]
    fn an_owned_active_hold_survives_repeated_external_power_resets() {
        let (mut lid, state) = fixture("external-power-resets");
        let deadline = crate::power::now_millis() + 60_000;
        lid.set_enabled(true, Some(deadline)).unwrap();
        for _ in 0..3 {
            state.lock().unwrap().disabled = false;
            lid.tick(Some(deadline)).unwrap();
            assert!(lid.status.active);
            assert!(state.lock().unwrap().disabled);
            let record: Record = serde_json::from_str(&std::fs::read_to_string(&lid.file).unwrap()).unwrap();
            assert!(record.active);
            assert_eq!(record.until, Some(deadline));
        }
        let note: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lid.file.with_extension("diagnostic.json")).unwrap()).unwrap();
        assert_eq!(note["event"], "external_reset");
        assert_eq!(note["phase"], "applied");
        lid.set_enabled(false, None).unwrap();
    }

    #[test]
    fn repair_does_not_restart_a_stopped_hold_or_override_heat_and_low_battery() {
        let (mut lid, state) = fixture("repair-boundaries");
        lid.set_enabled(true, None).unwrap();
        lid.stop().unwrap();
        lid.tick(None).unwrap();
        assert!(!state.lock().unwrap().disabled);
        assert_eq!(state.lock().unwrap().switches, vec![true, false]);
        for health in [Health { thermal: 2, ..SAFE }, Health { on_battery: true, percent: 10, ..SAFE }] {
            state.lock().unwrap().health = SAFE;
            lid.set_enabled(true, None).unwrap();
            {
                let mut s = state.lock().unwrap();
                s.disabled = false;
                s.health = health;
            }
            lid.tick(None).unwrap();
            assert!(!lid.status.active);
            assert!(!state.lock().unwrap().disabled);
            assert!(lid.status.paused.is_some());
        }
        lid.set_enabled(false, None).unwrap();
        state.lock().unwrap().health = SAFE;
        lid.tick(None).unwrap();
        assert!(!state.lock().unwrap().disabled);
    }

    /// A new app takes over while the watchdog is restoring the dead owner's hold.
    struct TakeoverDuringRestore { file: PathBuf }
    impl Platform for TakeoverDuringRestore {
        fn observe(&self) -> Result<Observation, String> { Ok(Observation { disabled: true, health: SAFE }) }
        fn switch(&self, _disabled: bool) -> Result<(), String> {
            std::fs::write(&self.file, r#"{"pid":4242,"until":null,"active":true}"#).map_err(|e| e.to_string())
        }
        fn recovery(&self, _enabled: bool, _record: &Path) -> Result<(), String> { Ok(()) }
        fn ready(&self) -> bool { true }
        fn authorize(&self) -> Result<(), String> { panic!("tests must never request admin permission") }
    }

    #[test]
    fn recovery_keeps_the_record_of_an_app_that_took_over_meanwhile() {
        let home = std::env::temp_dir().join(format!("bca-lid-{}-takeover", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join("lid.json");
        // pid 0x7ffffffe is not a running process.
        std::fs::write(&file, r#"{"pid":2147483646,"until":null,"active":true}"#).unwrap();
        recover(&file, &TakeoverDuringRestore { file: file.clone() }).unwrap();
        let record: Record = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!((record.pid, record.active), (4242, true));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn recovery_handles_crash_freeze_and_timer_but_leaves_other_holds_alone() {
        let mut r = Record { pid: 999, active: true, until: Some(500) };
        assert!(!needs_recovery(&r, true, SAFE, 499));
        assert!(needs_recovery(&r, true, SAFE, 500));
        assert!(needs_recovery(&r, false, SAFE, 100));
        assert!(needs_recovery(&r, true, Health { thermal: 2, ..SAFE }, 100));
        assert!(needs_recovery(&r, true, Health { on_battery: true, percent: 10, ..SAFE }, 100));
        r.active = false;
        assert!(!needs_recovery(&r, false, Health { thermal: 3, ..SAFE }, 999));
    }

    #[test]
    fn watchdog_restores_an_expired_live_session_and_retains_failed_recovery() {
        let (mut lid, state) = fixture("watchdog");
        lid.set_enabled(true, Some(1)).unwrap();
        state.lock().unwrap().fail_restore = true;
        assert!(recover(&lid.file, &*lid.platform).is_err());
        let record: Record = serde_json::from_str(&std::fs::read_to_string(&lid.file).unwrap()).unwrap();
        assert!(record.active);
        state.lock().unwrap().fail_restore = false;
        recover(&lid.file, &*lid.platform).unwrap();
        assert!(!state.lock().unwrap().disabled);
        lid.tick(Some(1)).unwrap();
        assert!(!lid.status.active);
        let switches = state.lock().unwrap().switches.len();
        // A restored/inactive record cannot switch someone else's new hold back off.
        state.lock().unwrap().disabled = true;
        recover(&lid.file, &*lid.platform).unwrap();
        assert!(state.lock().unwrap().disabled);
        assert_eq!(state.lock().unwrap().switches.len(), switches);
        std::fs::write(&lid.file, "invalid json").unwrap();
        assert!(recover(&lid.file, &*lid.platform).is_err());
        assert_eq!(state.lock().unwrap().switches.len(), switches);
    }

    #[test]
    fn admin_setup_runs_the_embedded_script_text_not_a_file() {
        let args = authorize_args(SETUP_SCRIPT, "o'brien \"x\"");
        assert_eq!(args[..6], ["-e", "on run argv", "-e", args[3].as_str(), "-e", "end run"]);
        assert!(args[3].starts_with("do shell script ") && args[3].ends_with(" with administrator privileges"));
        assert!(args[3].contains("quoted form of (item 1 of argv)") && args[3].contains("quoted form of (item 2 of argv)"));
        // Values only arrive as argv items, exactly as given; the AppleScript source holds neither.
        assert_eq!(args[6..], [SETUP_SCRIPT, "o'brien \"x\""]);
        assert!(!args[3].contains("o'brien"));
        // The only path run as root is the system shell; no script file is involved.
        assert_eq!(args[3].replace("/bin/zsh", "").matches('/').count(), 0);
    }

    /// Runs the same AppleScript without the administrator clause: argv must reach zsh unchanged,
    /// including quotes, `$`, backslashes and newlines.
    #[cfg(target_os = "macos")]
    #[test]
    fn admin_setup_argv_reaches_zsh_unchanged_without_asking_for_admin() {
        let script = "printf '%s|%s|' \"$0\" \"$1\"; print -rn -- 'it'\\''s \"$HOME\" \\n'\necho -n ' ok'";
        let user = "a b'c\"$(touch /nonexistent)";
        let mut args = authorize_args(script, user);
        args[3] = args[3].strip_suffix(" with administrator privileges").unwrap().to_string();
        let out = run("/usr/bin/osascript", &args.iter().map(String::as_str).collect::<Vec<_>>(), true).unwrap();
        assert_eq!(out.trim_end(), format!("setup-lid-mode.sh|{user}|it's \"$HOME\" \\n ok"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_restores_what_was_saved_and_reads_battery_flags() {
        use super::win::{health, restored, Actions};
        assert_eq!(restored(Some(Actions { ac: 0, dc: 2 })), Actions { ac: 0, dc: 2 });
        assert_eq!(restored(None), Actions { ac: 1, dc: 1 }, "lost values go back to Sleep");
        let on_battery = health((0, 1, 42));
        assert!(on_battery.on_battery && on_battery.percent == 42 && on_battery.thermal == 0);
        // A desktop: no system battery (flag 128, percent 255) is plugged in and full.
        let desktop = health((1, 128, 255));
        assert!(!desktop.on_battery && desktop.percent == 100);
        assert!(!health((0, 128, 255)).on_battery, "no battery is never on battery");
    }

    /// Reads the real lid setting and battery through powrprof without changing them.
    #[cfg(windows)]
    #[test]
    fn windows_native_status_reads_without_changing_anything() {
        let system = System::new(&std::env::temp_dir());
        assert!(system.ready());
        let before = system.observe().unwrap();
        let again = system.observe().unwrap();
        assert_eq!(before.disabled, again.disabled);
        assert!(before.health.percent <= 100);
    }

    #[test]
    fn owner_pid_rejects_values_that_are_not_a_single_process() {
        assert_eq!(owner_pid(4242), Some(4242));
        assert_eq!(owner_pid(i32::MAX as u32), Some(i32::MAX));
        for pid in [0, 1, 1 << 31, u32::MAX] { assert_eq!(owner_pid(pid), None, "{pid}"); }
    }

    #[test]
    fn a_corrupt_owner_pid_counts_as_dead_and_restores_sleep() {
        // u32::MAX used to become kill(-1, 0), which succeeds and kept a dead owner's hold on.
        for pid in [u32::MAX, 1 << 31] {
            let (lid, state) = fixture(&format!("corrupt-pid-{pid}"));
            state.lock().unwrap().disabled = true;
            std::fs::write(&lid.file, format!(r#"{{"pid":{pid},"until":null,"active":true}}"#)).unwrap();
            recover(&lid.file, &*lid.platform).unwrap();
            assert!(!state.lock().unwrap().disabled, "{pid}");
            let record: Record = serde_json::from_str(&std::fs::read_to_string(&lid.file).unwrap()).unwrap();
            assert!(!record.active, "{pid}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_status_reads_real_thermal_battery_and_sleep_without_changing_them() {
        let system = System::new(&std::env::temp_dir());
        let before = System::disabled().unwrap();
        let o = system.observe().unwrap();
        eprintln!("native power observation: {}", serde_json::json!({"disabled": o.disabled, "thermal": o.health.thermal, "on_battery": o.health.on_battery, "percent": o.health.percent}));
        assert!(o.health.thermal <= 3);
        assert!(o.health.percent <= 100);
        assert_eq!(o.disabled, before);
        assert_eq!(System::disabled().unwrap(), before);
    }

}
