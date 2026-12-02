//! Per-pane input gates (from the Tauri app's `pty.rs`): whoever holds a pane's gate is the only one typing or
//! pasting into it, so a queued message's composer check, paste and submit never interleave with keystrokes. The
//! native terminal takes the same gate around its own writes.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How long a caller waits for a pane whose terminal is not taking a keystroke.
pub const INPUT_WAIT: Duration = Duration::from_secs(5);

pub fn not_taking_input() -> String {
    crate::tr("终端没有在接收输入，这次的按键没有送出", "The terminal is not taking input; these keys were not sent").to_string()
}

/// One pane's input gate. Unlike a `MutexGuard`, the hold ([`GateHeld`]) can move to another thread, so a write that
/// outlives its caller's wait keeps the pane until the bytes are really in.
#[derive(Default)]
pub struct PaneGate {
    busy: Mutex<bool>,
    freed: Condvar,
}

pub struct GateHeld(Arc<PaneGate>);

impl PaneGate {
    /// Takes the gate, waiting at most `wait` for it; `None` when it stayed busy.
    pub fn acquire(self: &Arc<Self>, wait: Duration) -> Option<GateHeld> {
        let busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let (mut busy, _) = self.freed.wait_timeout_while(busy, wait, |busy| *busy).unwrap_or_else(|e| e.into_inner());
        if *busy {
            return None;
        }
        *busy = true;
        Some(GateHeld(Arc::clone(self)))
    }
}

impl Drop for GateHeld {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0.freed.notify_one();
    }
}

/// The gates of every pane, by tmux pane id. Cheap to clone; clones share the gates.
#[derive(Clone, Default)]
pub struct InputGates {
    inputs: Arc<Mutex<HashMap<String, Arc<PaneGate>>>>,
}

impl InputGates {
    pub fn gate(&self, pane: &str) -> Arc<PaneGate> {
        self.inputs.lock().unwrap_or_else(|e| e.into_inner()).entry(pane.to_string()).or_default().clone()
    }

    /// Runs `action` holding `pane`'s gate. The registry lock is released before waiting; unrelated panes remain
    /// usable. Waits at most `INPUT_WAIT`.
    pub fn serialize_input<T>(&self, pane: &str, action: impl FnOnce() -> T) -> Result<T, String> {
        let _held = self.gate(pane).acquire(INPUT_WAIT).ok_or_else(not_taking_input)?;
        Ok(action())
    }

    /// `serialize_input` without waiting: `None` when the pane is busy, so a caller with other panes to serve
    /// (the agents watcher's queued input) comes back to this one later.
    pub fn try_serialize_input<T>(&self, pane: &str, action: impl FnOnce() -> T) -> Option<T> {
        let _held = self.gate(pane).acquire(Duration::ZERO)?;
        Some(action())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_pane_refuses_a_try_and_other_panes_stay_free() {
        let gates = InputGates::default();
        let held = gates.gate("%1").acquire(Duration::ZERO).unwrap();
        assert!(gates.try_serialize_input("%1", || ()).is_none());
        assert_eq!(gates.try_serialize_input("%2", || 2), Some(2));
        drop(held);
        assert_eq!(gates.try_serialize_input("%1", || 1), Some(1));
    }
}
