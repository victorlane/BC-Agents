//! Steamcup controls inside BC Agents. Idle assertions belong to this process;
//! lid holds additionally have an independent crash/heat/battery recovery job.
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use crate::lid::{self, Lid};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode { #[default] Off, System, Display }

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Status {
    pub mode: Mode,
    pub until: Option<u64>,
    pub minutes: Option<u32>,
    pub lid: lid::Status,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    mode: Mode,
    lid_enabled: bool,
    until: Option<u64>,
    minutes: Option<u32>,
}

impl Default for Preferences {
    fn default() -> Self { Self { mode: Mode::System, lid_enabled: true, until: None, minutes: None } }
}

struct Session {
    hold: Option<(Mode, Assertion)>,
    until: Option<u64>,
    minutes: Option<u32>,
    lid: Lid,
    last_health_check: u64,
    waker: crate::clamshell::Waker,
    preferences: PathBuf,
}

impl Session {
    fn save(&mut self) -> Result<(), String> {
        let preferences = Preferences { mode: self.status().mode, lid_enabled: self.lid.status.enabled, until: self.until, minutes: self.minutes };
        let result = serde_json::to_string(&preferences).map_err(|e| e.to_string())
            .and_then(|text| crate::config::write_atomic(&self.preferences, &text));
        if let Err(error) = result {
            let error = format!("Power settings were not saved: {error}");
            self.lid.status.error = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }

    fn status(&self) -> Status {
        Status { mode: self.hold.as_ref().map_or(Mode::Off, |(m, _)| *m), until: self.until, minutes: self.minutes, lid: self.lid.status.clone() }
    }

    fn set(&mut self, mode: Mode) -> Result<(), String> {
        if mode == Mode::Off {
            self.lid.stop()?;
        }
        if self.status().mode == mode {
            if mode == Mode::Off { self.until = None; self.minutes = None; }
            return Ok(());
        }
        // Acquire first: a failed change must leave the existing hold intact.
        let next = if mode == Mode::Off { None } else { Some((mode, Assertion::create(mode)?)) };
        if mode != Mode::Off && self.hold.is_none() && self.lid.status.enabled { self.lid.begin(self.until)?; }
        if let Some((_, old)) = self.hold.as_ref() { old.release()?; }
        if let Some((_, old)) = self.hold.as_mut() { old.forget(); }
        self.hold = next;
        if mode == Mode::Off { self.until = None; self.minutes = None; }
        Ok(())
    }
}

pub struct Power(Mutex<Session>);

impl Power {
    pub fn new(home: &Path) -> Self {
        Self::with_platform(home, std::sync::Arc::new(lid::System::new(home)))
    }

    fn with_platform(home: &Path, platform: std::sync::Arc<dyn lid::Platform>) -> Self {
        let record = home.join("power-lid.json");
        let mut session = Session {
            hold: None, until: None, minutes: None, last_health_check: 0, waker: Default::default(),
            lid: Lid::new(record.clone(), platform.clone()), preferences: home.join("power-preferences.json"),
        };
        let preferences = match std::fs::read_to_string(&session.preferences) {
            Ok(text) => serde_json::from_str::<Preferences>(&text).map_err(|e| e.to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Preferences::default()),
            Err(error) => Err(error.to_string()),
        };
        let preferences = match preferences {
            Ok(value) if value.minutes.is_none_or(|m| (1..=10_080).contains(&m)) && value.until.is_some() == value.minutes.is_some() => value,
            Ok(_) => { session.lid.status.error = Some("The saved power timer is invalid; choose it again".into()); return Self(Mutex::new(session)); }
            Err(error) => { session.lid.status.error = Some(format!("Could not read power settings: {error}")); return Self(Mutex::new(session)); }
        };
        let expired = preferences.until.is_some_and(|end| now_millis() >= end);
        session.until = if expired { None } else { preferences.until };
        session.minutes = if expired { None } else { preferences.minutes };
        let mode = if expired { Mode::Off } else { preferences.mode };
        // Restore idle assertions separately: missing lid authorization must not prevent ordinary keep-awake.
        if let Err(error) = session.set(mode) { session.lid.status.error = Some(error); }
        // Lid-closed running: pmset on macOS, the power plan's lid action on Windows; elsewhere it stays off.
        session.lid.status.enabled = preferences.lid_enabled && cfg!(any(target_os = "macos", windows));
        if session.status().mode != Mode::Off && session.lid.status.enabled {
            // Retire only our recorded previous hold before acquiring a fresh one.
            if let Err(error) = lid::recover(&record, &*platform).and_then(|()| session.lid.begin(session.until)) {
                session.lid.status.error = Some(error);
            }
        }
        if expired { let _ = session.save(); }
        Self(Mutex::new(session))
    }

    pub fn get(&self) -> Result<Status, String> {
        self.0.lock().map(|s| s.status()).map_err(|e| e.to_string())
    }

    pub fn set(&self, mode: Mode) -> Result<Status, String> {
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        if let Err(e) = s.set(mode) { s.lid.status.error = Some(e.clone()); return Err(e); }
        s.save()?;
        Ok(s.status())
    }

    pub fn timer(&self, minutes: Option<u32>) -> Result<Status, String> {
        if minutes.is_some_and(|m| !(1..=10_080).contains(&m)) { return Err("The timer must be 1 to 10080 minutes".into()); }
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        let until = minutes.map(|m| now_millis() + u64::from(m) * 60_000);
        if s.hold.is_none() { s.set(Mode::System)?; }
        s.lid.deadline(until)?;
        s.until = until;
        s.minutes = minutes;
        s.save()?;
        Ok(s.status())
    }

    pub fn set_lid(&self, enabled: bool) -> Result<Status, String> {
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        let until = s.until;
        if let Err(e) = s.lid.set_enabled(enabled, until) { s.lid.status.error = Some(e.clone()); return Err(e); }
        if enabled && s.hold.is_none() {
            // begin() has already acquired the lid hold; don't acquire it twice.
            match Assertion::create(Mode::System) {
                Ok(a) => s.hold = Some((Mode::System, a)),
                Err(e) => { s.lid.set_enabled(false, None)?; return Err(e); }
            }
        }
        s.save()?;
        Ok(s.status())
    }

    /// On quit: releases this process's holds without replacing the user's startup preference with Off. Once lid
    /// sleep is restored the recovery job has nothing left to watch, so it is removed too; the next hold installs it
    /// again. A hold that could not be released keeps its recovery job.
    pub fn shutdown(&self) -> Result<(), String> {
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        s.set(Mode::Off)?;
        if s.lid.status.enabled && !s.lid.status.active { s.lid.retire_recovery()?; }
        Ok(())
    }

    pub fn authorize_lid(&self) -> Result<Status, String> {
        // The administrator prompt can stay open while an existing timer still expires.
        let platform = self.0.lock().map_err(|e| e.to_string())?.lid.platform.clone();
        platform.authorize()?;
        let ready = platform.ready();
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        s.lid.status.ready = ready;
        if !ready { return Err("Lid-closed permission has not taken effect".into()); }
        Ok(s.status())
    }

    pub fn expire(&self, now: u64) -> Result<bool, String> {
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        if s.until.is_some_and(|end| now >= end) { s.set(Mode::Off)?; s.save()?; return Ok(true); }
        Ok(false)
    }

    fn tick(&self, settings_changed: bool) -> Result<Option<Status>, String> {
        let now = now_millis();
        let expired = self.expire(now)?;
        let mut s = self.0.lock().map_err(|e| e.to_string())?;
        let before = s.status();
        if before.mode != Mode::Off && (settings_changed || now.saturating_sub(s.last_health_check) >= 15_000) {
            s.last_health_check = now;
            if let Err(e) = s.lid.tick(before.until) { s.lid.status.error = Some(e); }
        }
        if s.lid.status.active { s.waker.tick(now) } else { s.waker.reset() }
        let after = s.status();
        Ok((expired || before != after).then_some(after))
    }
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// Ticks `power` every second (and at once when the system's power settings change); a changed status goes out as
/// [`Event::PowerChanged`](crate::Event).
pub fn spawn_watcher(power: std::sync::Arc<Power>, bus: std::sync::Arc<crate::EventBus>) {
    std::thread::spawn(move || {
        let mut changes = SettingsChanges::new();
        let mut settings_changed = false;
        loop {
            let delay = match power.tick(settings_changed) {
                Ok(Some(status)) => { bus.emit(crate::Event::PowerChanged(status)); 1 }
                Ok(None) => 1,
                Err(e) => {
                    eprintln!("Steamcup: {e}");
                    if let Ok(mut status) = power.get() {
                        status.lid.error = Some(e);
                        bus.emit(crate::Event::PowerChanged(status));
                    }
                    15
                }
            };
            settings_changed = changes.wait(delay);
        }
    });
}

struct SettingsChanges {
    #[cfg(target_os = "macos")]
    registration: Option<(i32, i32)>,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn notify_register_file_descriptor(name: *const std::ffi::c_char, fd: *mut i32, flags: i32, token: *mut i32) -> u32;
    fn notify_cancel(token: i32) -> u32;
    #[cfg(test)]
    fn notify_post(name: *const std::ffi::c_char) -> u32;
}

impl SettingsChanges {
    fn new() -> Self {
        #[cfg(target_os = "macos")]
        {
            let (mut fd, mut token) = (-1, 0);
            let result = unsafe { notify_register_file_descriptor(c"com.apple.system.powermanagement.prefschange".as_ptr(), &mut fd, 0, &mut token) };
            if result == 0 { return Self { registration: Some((fd, token)) }; }
            eprintln!("Steamcup: cannot watch power setting changes ({result}); checking every second instead");
            Self { registration: None }
        }
        #[cfg(not(target_os = "macos"))]
        Self {}
    }

    fn wait(&mut self, seconds: u64) -> bool {
        #[cfg(target_os = "macos")]
        if let Some((fd, token)) = self.registration {
            let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let result = unsafe { libc::poll(&mut poll, 1, (seconds * 1000) as i32) };
            if result == 0 { return false; }
            if result < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted { return false; }
            if result > 0 && poll.revents & libc::POLLIN != 0 {
                let mut message = 0u32;
                if unsafe { libc::read(fd, (&mut message as *mut u32).cast(), 4) } == 4 { return true; }
            }
            eprintln!("Steamcup: the power change watch stopped; checking every second instead");
            // notify_cancel also closes its descriptor; it must not be closed twice.
            unsafe { notify_cancel(token); }
            self.registration = None;
        }
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        true
    }
}

impl Drop for SettingsChanges {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some((_, token)) = self.registration { unsafe { notify_cancel(token); } }
    }
}

impl Drop for Power {
    fn drop(&mut self) {
        if let Ok(s) = self.0.get_mut()
            && let Err(e) = s.lid.stop() {
            eprintln!("Steamcup: {e}; the background recovery task will keep restoring lid-closed sleep");
        }
    }
}

/// The keep-awake hold: macOS's IOPM assertion id, or Windows' power request handle with the request type it set.
struct Assertion(Option<u32>, #[cfg(windows)] Option<(usize, i32)>);

#[cfg(windows)]
#[repr(C)]
struct ReasonContext {
    version: u32,
    flags: u32,
    reason: *const u16,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn PowerCreateRequest(context: *const ReasonContext) -> *mut std::ffi::c_void;
    fn PowerSetRequest(request: *mut std::ffi::c_void, kind: i32) -> i32;
    fn PowerClearRequest(request: *mut std::ffi::c_void, kind: i32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(target_os = "macos")]
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: *const std::ffi::c_void, level: u32, name: *const std::ffi::c_void, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: *const std::ffi::c_void, text: *const std::ffi::c_char, encoding: u32) -> *const std::ffi::c_void;
    fn CFRelease(value: *const std::ffi::c_void);
}

impl Assertion {
    #[cfg(target_os = "macos")]
    fn create(mode: Mode) -> Result<Self, String> {
        let kind = match mode {
            Mode::System => c"PreventUserIdleSystemSleep",
            Mode::Display => c"PreventUserIdleDisplaySleep",
            Mode::Off => return Err("Normal sleep needs no keep-awake".into()),
        };
        let name = std::ffi::CString::new(format!("BC Agents keep awake {}", std::process::id())).unwrap();
        // Both CF strings are owned here and released after IOKit copies them.
        unsafe {
            let k = CFStringCreateWithCString(std::ptr::null(), kind.as_ptr(), 0x08000100);
            let n = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), 0x08000100);
            if k.is_null() || n.is_null() {
                if !k.is_null() { CFRelease(k); }
                if !n.is_null() { CFRelease(n); }
                return Err("Could not create the keep-awake setting".into());
            }
            let mut id = 0;
            let result = IOPMAssertionCreateWithName(k, 255, n, &mut id);
            CFRelease(k);
            CFRelease(n);
            if result != 0 { return Err(format!("Could not keep the Mac awake (system error {result})")); }
            Ok(Self(Some(id), #[cfg(windows)] None))
        }
    }

    /// Windows: a power request, the API behind "an app is preventing sleep" in `powercfg /requests`.
    #[cfg(windows)]
    fn create(mode: Mode) -> Result<Self, String> {
        const POWER_REQUEST_CONTEXT_SIMPLE_STRING: u32 = 0x1;
        let kind = match mode {
            Mode::System => 1,  // PowerRequestSystemRequired
            Mode::Display => 0, // PowerRequestDisplayRequired
            Mode::Off => return Err("Normal sleep needs no keep-awake".into()),
        };
        let reason: Vec<u16> = "BC Agents keeps agents running".encode_utf16().chain(std::iter::once(0)).collect();
        let context = ReasonContext { version: 0, flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING, reason: reason.as_ptr() };
        // SAFETY: `context` and its string live for the call; the handle is checked and owned by the Assertion.
        unsafe {
            let handle = PowerCreateRequest(&context);
            if handle.is_null() || handle as isize == -1 {
                return Err("Could not create the keep-awake setting".into());
            }
            if PowerSetRequest(handle, kind) == 0 {
                CloseHandle(handle);
                return Err("Could not keep this PC awake".into());
            }
            Ok(Self(None, Some((handle as usize, kind))))
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn create(_mode: Mode) -> Result<Self, String> {
        Err("Keep-awake works only on macOS and Windows for now".into())
    }

    fn release(&self) -> Result<(), String> {
        #[cfg(windows)]
        if let Some((handle, kind)) = self.1 {
            // SAFETY: the handle came from PowerCreateRequest and is released once, here (Drop).
            unsafe {
                PowerClearRequest(handle as *mut std::ffi::c_void, kind);
                CloseHandle(handle as *mut std::ffi::c_void);
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(id) = self.0 {
            let result = unsafe { IOPMAssertionRelease(id) };
            if result != 0 { return Err(format!("Could not restore normal sleep (system error {result})")); }
        }
        Ok(())
    }
}

impl Assertion {
    /// Marks the hold as released, so Drop does not release it again.
    fn forget(&mut self) {
        self.0 = None;
        #[cfg(windows)]
        {
            self.1 = None;
        }
    }
}

impl Drop for Assertion {
    fn drop(&mut self) {
        if let Err(e) = self.release() { eprintln!("{e}"); }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    static ASSERTION_LOCK: Mutex<()> = Mutex::new(());

    struct FakeLid { disabled: Mutex<bool>, ready: bool, recovery: Mutex<Option<bool>> }
    impl lid::Platform for FakeLid {
        fn observe(&self) -> Result<lid::Observation, String> {
            Ok(lid::Observation { disabled: *self.disabled.lock().unwrap(), health: lid::Health { thermal: 0, on_battery: false, percent: 80 } })
        }
        fn switch(&self, disabled: bool) -> Result<(), String> { *self.disabled.lock().unwrap() = disabled; Ok(()) }
        fn recovery(&self, enabled: bool, _: &Path) -> Result<(), String> { *self.recovery.lock().unwrap() = Some(enabled); Ok(()) }
        fn ready(&self) -> bool { self.ready }
        fn authorize(&self) -> Result<(), String> { panic!("tests must not request administrator access") }
    }

    fn fixture(preferences: Option<Preferences>, ready: bool) -> (PathBuf, std::sync::Arc<FakeLid>, Power) {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let home = std::env::temp_dir().join(format!("bca-power-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        if let Some(preferences) = preferences {
            std::fs::write(home.join("power-preferences.json"), serde_json::to_string(&preferences).unwrap()).unwrap();
        }
        let platform = std::sync::Arc::new(FakeLid { disabled: Mutex::new(false), ready, recovery: Mutex::new(None) });
        let power = Power::with_platform(&home, platform.clone());
        (home, platform, power)
    }

    fn assertions() -> String {
        let out = bca::platform::command("/usr/bin/pmset").args(["-g", "assertions"]).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn real_assertion_follows_mode_and_is_released_on_drop() {
        let _guard = ASSERTION_LOCK.lock().unwrap();
        let name = format!("BC Agents keep awake {}", std::process::id());
        let (home, _, power) = fixture(Some(Preferences { mode: Mode::Off, lid_enabled: false, ..Preferences::default() }), true);
        assert_eq!(power.get().unwrap().mode, Mode::Off);
        assert_eq!(power.set(Mode::System).unwrap().mode, Mode::System);
        assert!(assertions().lines().any(|l| l.contains(&name) && l.contains("PreventUserIdleSystemSleep")));
        assert_eq!(power.set(Mode::System).unwrap().mode, Mode::System);
        assert_eq!(assertions().lines().filter(|l| l.contains(&name)).count(), 1);
        assert_eq!(power.set(Mode::Display).unwrap().mode, Mode::Display);
        let a = assertions();
        assert!(a.lines().any(|l| l.contains(&name) && l.contains("PreventUserIdleDisplaySleep")));
        assert_eq!(a.lines().filter(|l| l.contains(&name)).count(), 1);
        assert_eq!(power.set(Mode::Off).unwrap().mode, Mode::Off);
        assert!(!assertions().contains(&name));
        power.set(Mode::System).unwrap();
        drop(power);
        assert!(!assertions().contains(&name));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn timed_hold_expires_and_mode_changes_keep_its_deadline() {
        let _guard = ASSERTION_LOCK.lock().unwrap();
        let (home, _, power) = fixture(Some(Preferences { mode: Mode::Off, lid_enabled: false, ..Preferences::default() }), true);
        let timed = power.timer(Some(30)).unwrap();
        assert_eq!(timed.mode, Mode::System);
        assert_eq!(timed.minutes, Some(30));
        let deadline = timed.until.unwrap();
        assert!(deadline > now_millis());
        let display = power.set(Mode::Display).unwrap();
        assert_eq!(display.until, Some(deadline));
        assert!(!power.expire(deadline - 1).unwrap());
        assert_eq!(power.get().unwrap().mode, Mode::Display);
        assert!(power.expire(deadline).unwrap());
        let stopped = power.get().unwrap();
        assert_eq!(stopped.mode, Mode::Off);
        assert_eq!(stopped.until, None);
        assert_eq!(stopped.minutes, None);

        power.timer(Some(1)).unwrap();
        let indefinite = power.timer(None).unwrap();
        assert_eq!(indefinite.mode, Mode::System);
        assert_eq!(indefinite.until, None);
        assert_eq!(indefinite.minutes, None);
        power.timer(Some(1)).unwrap();
        assert_eq!(power.set(Mode::Off).unwrap().until, None);
        assert!(!power.expire(u64::MAX).unwrap());
        assert!(power.timer(Some(0)).is_err());
        assert!(power.timer(Some(10_081)).is_err());
        assert_eq!(power.get().unwrap().mode, Mode::Off);
        drop(power);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn lid_is_on_by_default_and_user_choices_survive_shutdown_and_restart() {
        let _guard = ASSERTION_LOCK.lock().unwrap();
        let (home, platform, power) = fixture(None, true);
        assert_eq!(power.get().unwrap().mode, Mode::System);
        assert!(power.get().unwrap().lid.active);
        power.set(Mode::Display).unwrap();
        assert_eq!(*platform.recovery.lock().unwrap(), Some(true));
        power.shutdown().unwrap();
        assert!(!*platform.disabled.lock().unwrap());
        assert_eq!(*platform.recovery.lock().unwrap(), Some(false), "a quit with lid sleep restored leaves no recovery job");
        drop(power);
        let reopened = Power::with_platform(&home, platform.clone());
        assert_eq!(reopened.get().unwrap().mode, Mode::Display);
        assert!(reopened.get().unwrap().lid.active);
        reopened.set_lid(false).unwrap();
        reopened.set(Mode::Off).unwrap();
        reopened.shutdown().unwrap();
        drop(reopened);
        let reopened = Power::with_platform(&home, platform);
        assert_eq!(reopened.get().unwrap().mode, Mode::Off);
        assert!(!reopened.get().unwrap().lid.enabled);
        drop(reopened);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn restart_keeps_timer_deadline_and_does_not_restart_an_expired_timer() {
        let _guard = ASSERTION_LOCK.lock().unwrap();
        let (home, platform, power) = fixture(None, true);
        let deadline = power.timer(Some(30)).unwrap().until;
        power.shutdown().unwrap(); drop(power);
        let reopened = Power::with_platform(&home, platform.clone());
        assert_eq!(reopened.get().unwrap().until, deadline);
        reopened.shutdown().unwrap(); drop(reopened);
        let expired = Preferences { mode: Mode::Display, lid_enabled: true, until: Some(now_millis() - 1), minutes: Some(30) };
        std::fs::write(home.join("power-preferences.json"), serde_json::to_string(&expired).unwrap()).unwrap();
        let reopened = Power::with_platform(&home, platform);
        assert_eq!(reopened.get().unwrap().mode, Mode::Off);
        assert_eq!(reopened.get().unwrap().until, None);
        assert!(!reopened.get().unwrap().lid.active);
        drop(reopened);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn power_change_repairs_an_active_hold_immediately_but_expiry_and_stop_win() {
        let _guard = ASSERTION_LOCK.lock().unwrap();
        let (home, platform, power) = fixture(None, true);
        power.0.lock().unwrap().last_health_check = now_millis();
        *platform.disabled.lock().unwrap() = false;
        power.tick(false).unwrap();
        assert!(!*platform.disabled.lock().unwrap());
        power.tick(true).unwrap();
        assert!(*platform.disabled.lock().unwrap());
        power.0.lock().unwrap().until = Some(now_millis() - 1);
        power.tick(true).unwrap();
        assert_eq!(power.get().unwrap().mode, Mode::Off);
        assert!(!*platform.disabled.lock().unwrap());
        power.tick(true).unwrap();
        assert!(!*platform.disabled.lock().unwrap());
        power.set(Mode::Display).unwrap();
        power.set_lid(false).unwrap();
        power.tick(true).unwrap();
        assert!(!*platform.disabled.lock().unwrap());
        drop(power);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn native_power_notification_wakes_the_watcher_without_changing_power() {
        let name = std::ffi::CString::new(format!("eu.bmlabs.bcagents.test.power.{}", std::process::id())).unwrap();
        let (mut fd, mut token) = (-1, 0);
        assert_eq!(unsafe { notify_register_file_descriptor(name.as_ptr(), &mut fd, 0, &mut token) }, 0);
        let mut changes = SettingsChanges { registration: Some((fd, token)) };
        assert!(!changes.wait(0));
        assert_eq!(unsafe { notify_post(name.as_ptr()) }, 0);
        assert!(changes.wait(1));
        assert!(!changes.wait(0));
    }

    #[test]
    fn missing_authorization_and_preference_errors_are_visible_without_prompts() {
        let _guard = ASSERTION_LOCK.lock().unwrap();
        let (home, platform, power) = fixture(None, false);
        let status = power.get().unwrap();
        assert_eq!(status.mode, Mode::System);
        assert!(!status.lid.active);
        assert!(status.lid.error.is_some());
        drop(power);
        let file = home.join("power-preferences.json");
        std::fs::write(&file, "broken settings").unwrap();
        let power = Power::with_platform(&home, platform);
        assert_eq!(power.get().unwrap().mode, Mode::Off);
        assert!(power.get().unwrap().lid.error.is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "broken settings");
        std::fs::remove_file(&file).unwrap(); std::fs::create_dir(&file).unwrap();
        assert!(power.set(Mode::Display).is_err());
        assert_eq!(power.get().unwrap().mode, Mode::Display);
        assert!(power.get().unwrap().lid.error.unwrap().contains("were not saved"));
        drop(power);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn invalid_mode_is_rejected_at_command_boundary() {
        assert!(serde_json::from_str::<Mode>("\"lid\"").is_err());
    }
}
