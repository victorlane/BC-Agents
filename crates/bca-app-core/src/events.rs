//! What the Tauri app pushed to its page with `app.emit(...)`: here an [`Event`] on every subscriber's channel.
//! The UI subscribes once and drains its receiver on its own executor.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

/// A change the app logic reports on its own (watchers, notification clicks); the UI reacts to it.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // a few events a second at most; boxing buys nothing
pub enum Event {
    /// The whole agent list, sent only when it changed (`agents::spawn_watcher`; was `agents`).
    Agents(Vec<crate::agents::AgentView>),
    /// Installed agent CLIs, after the login shell's PATH arrived (`clis::spawn_shell_read`; was `clis`).
    Clis(crate::clis::Report),
    /// Usage limits, sent only when the numbers changed (`limits::spawn_watcher`; was `limits`).
    Limits(crate::limits::Limits),
    /// Keep-awake state (`power::spawn_watcher`; was `power-changed`).
    PowerChanged(crate::power::Status),
    /// A notification was clicked: show this agent (was `notify-jump`).
    NotifyJump { agent: String },
    /// A notification could not be shown (was `notify-error`).
    NotifyError(String),
    /// An automation or a custom bot changed or ran (`automations`): pages showing them read them again.
    Automations,
    /// A newer release is on the update feed (`update::check`, at most once a day at launch).
    UpdateAvailable(crate::update::Available),
}

/// Fan-out of [`Event`]s to every live subscriber. A subscriber whose receiver is gone is dropped on the next emit.
#[derive(Default)]
pub struct EventBus {
    subscribers: Mutex<Vec<Sender<Event>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = channel();
        self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
        rx
    }

    pub fn emit(&self, event: Event) {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_subscriber_gets_each_event_and_gone_ones_are_dropped() {
        let bus = EventBus::new();
        let a = bus.subscribe();
        let b = bus.subscribe();
        bus.emit(Event::NotifyError("x".into()));
        assert!(matches!(a.try_recv(), Ok(Event::NotifyError(m)) if m == "x"));
        assert!(matches!(b.try_recv(), Ok(Event::NotifyError(_))));
        drop(b);
        bus.emit(Event::NotifyJump { agent: "c".into() });
        assert!(matches!(a.try_recv(), Ok(Event::NotifyJump { agent }) if agent == "c"));
        assert_eq!(bus.subscribers.lock().unwrap().len(), 1);
    }
}
