//! Background notifications (APP-SPEC-B4). Tauri's notification plugin has no click callback on the desktop, so the
//! notification goes out through `mac-notification-sys` (the crate under notify-rust on macOS), which can wait for the
//! click. Each notification waits in its own thread; only a real click brings the window forward and names the agent.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::sync::Arc;

/// The bundle identifier the notifications go out under when not running from a bundle (`CFBundleIdentifier` in
/// `scripts/release/package-native-mac.sh`).
pub const IDENTIFIER: &str = "eu.bmlabs.bcagents";

/// Called with the agent's name when its notification is clicked, or with a message when one failed to show.
pub type Callback = Arc<dyn Fn(String) + Send + Sync>;

/// What happens on a click and on a late failure. [`Handlers::bus`] sends them as events.
#[derive(Clone)]
pub struct Handlers {
    pub on_click: Callback,
    pub on_error: Callback,
}

impl Handlers {
    /// A click brings nothing forward by itself: the UI shows its window on [`Event::NotifyJump`](crate::Event).
    pub fn bus(bus: Arc<crate::EventBus>) -> Self {
        let errors = bus.clone();
        Handlers {
            on_click: Arc::new(move |agent| bus.emit(crate::Event::NotifyJump { agent })),
            on_error: Arc::new(move |message| errors.emit(crate::Event::NotifyError(message))),
        }
    }
}

/// A notification BC Agents sent. `mac-notification-sys` gives no handle on it, so it is found in Notification Center
/// by its title and text.
struct Entry {
    id: u64,
    agent: String,
    title: String,
    body: String,
}

/// How long a withdrawn notification is looked for when it never shows up as delivered (its words changed on the
/// way, say), so the sweeping stops.
const WITHDRAWN_FOR: Duration = Duration::from_secs(30);

/// What BC Agents sent and what of it is to come out. A notification is `live` until it is withdrawn (its agent was
/// handled) or its waiter ends (clicked, dismissed, removed). A withdrawn one stays listed until its waiter ends,
/// because macOS can list it as delivered only after the withdrawal: each sweep takes out whatever has shown up.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) struct Registry {
    next: u64,
    live: Vec<Entry>,
    withdrawn: Vec<(Entry, Instant)>,
    /// A thread is sweeping every 250 ms (see `mac::sweep_until_done`).
    pub(crate) sweeping: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Registry {
    pub(crate) const fn new() -> Self {
        Registry { next: 0, live: Vec::new(), withdrawn: Vec::new(), sweeping: false }
    }

    /// Records a notification about to go out; the agent's older ones are withdrawn.
    pub(crate) fn add(&mut self, agent: &str, title: &str, body: &str, now: Instant) -> u64 {
        self.withdraw(&[agent.to_string()], now);
        self.next += 1;
        self.live.push(Entry { id: self.next, agent: agent.into(), title: title.into(), body: body.into() });
        self.next
    }

    pub(crate) fn withdraw(&mut self, agents: &[String], now: Instant) {
        let (gone, kept): (Vec<Entry>, Vec<Entry>) = self.live.drain(..).partition(|e| agents.contains(&e.agent));
        self.live = kept;
        self.withdrawn.extend(gone.into_iter().map(|e| (e, now)));
    }

    pub(crate) fn is_live(&self, id: u64) -> bool {
        self.live.iter().any(|e| e.id == id)
    }

    /// Its waiter ended: the notification is no longer in Notification Center.
    pub(crate) fn finished(&mut self, id: u64) {
        self.live.retain(|e| e.id != id);
        self.withdrawn.retain(|(e, _)| e.id != id);
    }

    /// Which of the delivered notifications (title, text) to take out: those showing a withdrawn one's words. Words
    /// also sent for an agent that stays are left: a notification too many beats one lost.
    pub(crate) fn take_out(&mut self, delivered: &[(String, String)], now: Instant) -> Vec<usize> {
        self.withdrawn.retain(|(_, at)| now.duration_since(*at) < WITHDRAWN_FOR);
        let shows = |e: &Entry, (title, body): &(String, String)| &e.title == title && &e.body == body;
        delivered
            .iter()
            .enumerate()
            .filter(|(_, d)| self.withdrawn.iter().any(|(e, _)| shows(e, d)) && !self.live.iter().any(|e| shows(e, d)))
            .map(|(i, _)| i)
            .collect()
    }

    /// A withdrawn notification may still show up, so sweeping goes on.
    pub(crate) fn pending(&self) -> bool {
        !self.withdrawn.is_empty()
    }
}

/// Nothing inside the lock leaves the registry half-changed, so a poisoned lock is safe to reuse.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn lock(registry: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    registry.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held by the sweeping thread: if a pass panics, unwinding clears `sweeping` so a later `remove` starts a new
/// sweeper. A normal stop clears it itself, under the lock, and this does nothing.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct SweepingGuard<'a>(&'a Mutex<Registry>);

impl Drop for SweepingGuard<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            lock(self.0).sweeping = false;
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Handlers;
    use mac_notification_sys::{Notification, NotificationResponse, set_application};
    use super::{Registry, SweepingGuard, lock};
    use objc2::rc::autoreleasepool;
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    /// The id of the bundle we are running from. A renamed copy has a different id from the compiled-in one, and
    /// the notification belongs to (and its click activates) whatever id is set, so the Info.plist is asked.
    fn bundle_id() -> String {
        crate::config::running_bundle_id().unwrap_or_else(|| super::IDENTIFIER.to_string())
    }

    static SET: OnceLock<Result<(), String>> = OnceLock::new();

    /// `set_application` works once per process, and a notification sent before it would come from Finder.
    fn ensure_application() -> Result<(), String> {
        SET.get_or_init(|| {
            let id = bundle_id();
            set_application(&id).map_err(|e| format!("notifications: cannot use bundle id {id}: {e}"))
        })
        .clone()
    }

    static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());

    fn registry() -> MutexGuard<'static, Registry> {
        lock(&REGISTRY)
    }

    /// Outside an app bundle (`cargo run`, the bare release binary) macOS may give no notification centre, or one
    /// that answers nil. The generated bindings assume non-nil and panic, which took the whole app down (11-23).
    #[allow(deprecated)]
    fn center() -> Option<objc2::rc::Retained<objc2_foundation::NSUserNotificationCenter>> {
        use objc2::{msg_send, ClassType};
        unsafe { msg_send![objc2_foundation::NSUserNotificationCenter::class(), defaultUserNotificationCenter] }
    }

    pub fn send(agent: String, title: String, body: String, handlers: Handlers) -> Result<(), String> {
        if center().is_none() {
            return Err("Notifications work only in an installed BC Agents.app (this copy is not running from an app bundle).".to_string());
        }
        ensure_application()?;
        // One notification per agent: a newer state replaces the older one.
        let id = registry().add(&agent, &title, &body, Instant::now());
        sweep_until_done();
        std::thread::spawn(move || {
            // Already handled before it went out: send nothing.
            if !registry().is_live(id) {
                registry().finished(id);
                return;
            }
            // This raw thread has no autorelease pool of its own.
            let sent = autoreleasepool(|_| Notification::new().title(&title).message(&body).default_sound().wait_for_click(true).send());
            // Clicked, dismissed or removed: it is out of Notification Center, nothing is left to take out.
            registry().finished(id);
            match sent {
                // Closed, expired or slid into the notification centre all come back as something else: not a click.
                Ok(NotificationResponse::Click) => (handlers.on_click)(agent),
                Ok(_) => {}
                Err(e) => {
                    let message = format!("notification for {agent} failed: {e}");
                    eprintln!("bca-app: {message}");
                    (handlers.on_error)(message);
                }
            }
        });
        Ok(())
    }

    /// Takes these agents' notifications out of Notification Center and leaves every other agent's. Each one sent
    /// with `wait_for_click` keeps a 0.5 s timer on the main run loop that asks the notification service,
    /// synchronously, for every delivered notification, until that one is gone. Left there they pile up: 11-16,
    /// after two hours, 36 timers held the main thread 95% of the time and typed keys waited behind them. So the
    /// page removes an agent's notification once it no longer needs the user or is in front of them, and a new one
    /// replaces the agent's older one. Removing ends its waiter as a dismissal, not a click.
    pub fn remove(agents: &[String]) {
        // Nothing was sent yet (and the bundle id is not set up): nothing to remove.
        if !matches!(SET.get(), Some(Ok(()))) || agents.is_empty() {
            return;
        }
        registry().withdraw(agents, Instant::now());
        sweep_until_done();
    }

    /// One pass over Notification Center: `None` when there is no centre to ask, else whether a withdrawn
    /// notification may still show up there. The registry is locked only to pick what to take out; the centre's
    /// calls (synchronous XPC to the notification service) run without it, so `send` and `remove` never wait on
    /// them. The pool drains the autoreleased objects those calls return: on the sweeping thread nothing else would.
    #[allow(deprecated)] // NSUserNotification is what mac-notification-sys delivers through.
    fn sweep() -> Option<bool> {
        autoreleasepool(|_| {
            let center = center()?;
            // Outside an app bundle the centre exists but answers nil here; the binding would panic on that.
            let list: Option<objc2::rc::Retained<objc2_foundation::NSArray<objc2_foundation::NSUserNotification>>> =
                unsafe { objc2::msg_send![&*center, deliveredNotifications] };
            let list = list?;
            let delivered: Vec<_> = list.iter().collect();
            let words: Vec<(String, String)> = delivered
                .iter()
                .map(|n| {
                    let title = n.title().map(|t| t.to_string()).unwrap_or_default();
                    let body = n.informativeText().map(|t| t.to_string()).unwrap_or_default();
                    (title, body)
                })
                .collect();
            let gone = registry().take_out(&words, Instant::now());
            for i in gone {
                center.removeDeliveredNotification(&delivered[i]);
            }
            Some(registry().pending())
        })
    }

    /// Sweeps now, and again every 250 ms while a withdrawn notification has not gone yet: one that was withdrawn
    /// before macOS listed it as delivered is taken out when it shows up.
    fn sweep_until_done() {
        if sweep() != Some(true) {
            return;
        }
        {
            let mut registry = registry();
            if registry.sweeping {
                return;
            }
            registry.sweeping = true;
        }
        std::thread::spawn(|| {
            // A panic in a pass must not leave `sweeping` set, or no thread would sweep again.
            let _cleared_on_panic = SweepingGuard(&REGISTRY);
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let more = sweep();
                let mut registry = registry();
                // Stopping is decided under the lock that `sweep_until_done` checks: a withdrawal made since the
                // pass is swept by this thread, not left behind a flag that says one is running.
                if more.is_none() || (more == Some(false) && !registry.pending()) {
                    registry.sweeping = false;
                    return;
                }
            }
        });
    }
}

/// Shows a notification; a click on it calls `handlers.on_click` with the agent's name (the UI brings its window
/// forward and jumps to the agent). A failure after it went out reaches `handlers.on_error`.
#[cfg(target_os = "macos")]
pub fn send(agent: String, title: String, body: String, handlers: Handlers) -> Result<(), String> {
    mac::send(agent, title, body, handlers)
}

/// Removes these agents' notifications and keeps the others. See `mac::remove`.
#[cfg(target_os = "macos")]
pub fn remove(agents: &[String]) {
    mac::remove(agents)
}

/// Windows: a toast; a click calls `handlers.on_click`, as on macOS. The app id (the bundle identifier) is registered
/// for this user before the first one (`platform::register_app_id`, with the installed icon beside the exe): Windows
/// drops a toast under an id it does not know without an error. Should that fail, the toast goes out under
/// PowerShell's id instead of not at all. Windows withdraws toasts on its own (Action Center keeps a short history),
/// so `remove` has nothing to take out.
#[cfg(windows)]
pub fn send(agent: String, title: String, body: String, handlers: Handlers) -> Result<(), String> {
    use tauri_winrt_notification::Toast;
    static REGISTERED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    let registered = REGISTERED.get_or_init(|| {
        let icon = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("icon.ico"))).filter(|i| i.is_file());
        bca::platform::register_app_id(IDENTIFIER, "BC Agents", icon.as_deref())
    });
    let app_id = match registered {
        Ok(()) => IDENTIFIER,
        Err(e) => {
            eprintln!("bca-app: {e}");
            Toast::POWERSHELL_APP_ID
        }
    };
    let toast = |app_id: &str| {
        let (on_click, agent) = (handlers.on_click.clone(), agent.clone());
        Toast::new(app_id).title(&title).text1(&body).on_activated(move |_| {
            on_click(agent.clone());
            Ok(())
        })
    };
    toast(app_id)
        .show()
        .or_else(|_| toast(Toast::POWERSHELL_APP_ID).show())
        .map_err(|e| format!("notification for {agent} failed: {e}"))
}

#[cfg(windows)]
pub fn remove(_agents: &[String]) {}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn remove(_agents: &[String]) {}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn send(_agent: String, _title: String, _body: String, _handlers: Handlers) -> Result<(), String> {
    Err("notifications are only supported on macOS and Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for Notification Center: what `take_out` picks is taken out of `delivered`.
    fn sweep(registry: &mut Registry, delivered: &mut Vec<(String, String)>, now: Instant) {
        let gone = registry.take_out(delivered, now);
        let mut i = 0;
        delivered.retain(|_| {
            i += 1;
            !gone.contains(&(i - 1))
        });
    }

    fn words(title: &str, body: &str) -> (String, String) {
        (title.to_string(), body.to_string())
    }

    #[test]
    fn a_notification_delivered_after_its_session_was_handled_is_taken_out() {
        let now = Instant::now();
        let mut registry = Registry::new();
        let mut delivered = Vec::new();
        let a = registry.add("a", "A", "Needs approval", now);
        registry.add("b", "B", "Done", now);
        delivered.push(words("B", "Done"));

        // A is handled before macOS lists its notification as delivered.
        registry.withdraw(&["a".to_string()], now);
        sweep(&mut registry, &mut delivered, now);
        assert!(registry.pending());

        // It shows up late: the next sweep takes it out, and B, still waiting, keeps its own.
        delivered.push(words("A", "Needs approval"));
        sweep(&mut registry, &mut delivered, now);
        assert_eq!(delivered, vec![words("B", "Done")]);

        // Its waiter ends with the removal: nothing is left to sweep for.
        registry.finished(a);
        assert!(!registry.pending());
    }

    #[test]
    fn a_newer_notification_replaces_the_agents_older_one() {
        let now = Instant::now();
        let mut registry = Registry::new();
        let old = registry.add("a", "A", "First round", now);
        let mut delivered = vec![words("A", "First round")];
        let new = registry.add("a", "A", "Second round", now);
        assert!(!registry.is_live(old) && registry.is_live(new));
        delivered.push(words("A", "Second round"));
        sweep(&mut registry, &mut delivered, now);
        assert_eq!(delivered, vec![words("A", "Second round")]);
    }

    #[test]
    fn the_same_words_sent_for_an_agent_that_stays_are_kept() {
        let now = Instant::now();
        let mut registry = Registry::new();
        registry.add("a", "Same name", "Done", now);
        registry.add("b", "Same name", "Done", now);
        let mut delivered = vec![words("Same name", "Done"), words("Same name", "Done")];
        registry.withdraw(&["a".to_string()], now);
        sweep(&mut registry, &mut delivered, now);
        assert_eq!(delivered.len(), 2);
    }

    #[test]
    fn one_that_never_shows_up_stops_being_looked_for() {
        let now = Instant::now();
        let mut registry = Registry::new();
        registry.add("a", "A", "Needs approval", now);
        registry.withdraw(&["a".to_string()], now);
        sweep(&mut registry, &mut Vec::new(), now + WITHDRAWN_FOR);
        assert!(!registry.pending());
    }

    #[test]
    fn a_sweeper_that_panics_does_not_leave_sweeping_set() {
        static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());
        lock(&REGISTRY).sweeping = true;
        let crashed = std::thread::spawn(|| {
            let _guard = SweepingGuard(&REGISTRY);
            let _held = lock(&REGISTRY);
            panic!("a pass failed");
        })
        .join();
        assert!(crashed.is_err());
        // The lock was poisoned by the panic and is still usable; the flag is clear for the next sweeper.
        assert!(!lock(&REGISTRY).sweeping);
    }

    #[test]
    fn a_sweeper_that_stops_normally_leaves_the_flag_to_its_owner() {
        static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());
        lock(&REGISTRY).sweeping = true;
        drop(SweepingGuard(&REGISTRY));
        assert!(lock(&REGISTRY).sweeping);
    }
}
