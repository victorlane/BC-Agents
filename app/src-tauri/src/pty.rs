use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use std::collections::HashMap;
#[cfg(unix)]
use std::fs::File;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::BorrowedFd;
#[cfg(test)]
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

#[derive(Clone, Serialize)]
struct PtyData {
    id: u32,
    data: String,
    /// Bytes emitted for this PTY so far, this event included. The page hands it back through `pty_ack` once its
    /// terminal has taken the text in (`Ptys::ack`).
    seq: u64,
}

#[derive(Clone, Serialize)]
struct PtyExit {
    id: u32,
    code: Option<u32>,
}

/// A started attachment not yet registered.
struct Started {
    session: Session,
    reader: Box<dyn Read + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    flow: Arc<Flow>,
}

/// What the output pump of a registered attachment needs.
struct Pumped {
    reader: Box<dyn Read + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    flow: Arc<Flow>,
}

fn reap(child: &mut Box<dyn portable_pty::Child + Send + Sync>) {
    if let Err(e) = child.kill() {
        eprintln!("bca-app: ending an unregistered terminal client: {e}");
    }
    let _ = child.wait();
}

struct Session {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: InputQueue,
    input: Arc<PaneGate>,
    pane: String,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    flow: Arc<Flow>,
    /// The page instance (one loaded document) that attached it; see `Ptys::claim`.
    owner: String,
}

/// All live PTYs, keyed by the id handed to the frontend.
#[derive(Default, Clone)]
pub struct Ptys {
    next_id: Arc<AtomicU32>,
    sessions: Arc<Mutex<HashMap<u32, Arc<Session>>>>,
    inputs: Arc<Mutex<HashMap<String, Arc<PaneGate>>>>,
    /// The page instance whose attachments are live, with when its document's navigation started. A reloaded page
    /// is a new instance with a later start.
    owner: Arc<Mutex<Option<(String, f64)>>>,
}

impl Ptys {
    pub fn spawn(
        &self,
        app: AppHandle,
        program: &str,
        args: &[String],
        size: PtySize,
        cwd: Option<&str>,
        env: &[(String, String)],
        pane: &str,
        owner: &str,
    ) -> Result<u32, String> {
        let (id, Pumped { reader, mut child, flow }) = self.register(owner, self.start(program, args, size, cwd, env, pane, owner)?)?;
        let sessions = Arc::clone(&self.sessions);
        std::thread::spawn(move || {
            pump_output(reader, &flow, |data, seq| {
                let _ = app.emit("pty-data", PtyData { id, data, seq });
            });
            let code = child.wait().ok().map(|s| s.exit_code());
            sessions.lock().unwrap().remove(&id);
            let _ = app.emit("pty-exit", PtyExit { id, code });
        });
        Ok(id)
    }

    /// Starts `program` on a new PTY; nothing is registered yet (`register`).
    #[allow(clippy::too_many_arguments)]
    fn start(
        &self,
        program: &str,
        args: &[String],
        size: PtySize,
        cwd: Option<&str>,
        env: &[(String, String)],
        pane: &str,
        owner: &str,
    ) -> Result<Started, String> {
        let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;

        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        if let Some(cwd) = cwd {
            cmd.cwd(cwd);
        }
        // A GUI app launched from Finder has no locale; without UTF-8 tmux mangles Chinese.
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env_remove("NO_COLOR");
        cmd.env("LANG", "en_US.UTF-8");
        // tmux refuses to nest when TMUX is set (the app may be started from inside tmux).
        cmd.env_remove("TMUX");
        for (k, v) in env {
            cmd.env(k, v);
        }

        let mut child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        // Keeping our copy of the slave open would stop the reader from ever seeing EOF.
        drop(pair.slave);
        let opened = (|| {
            let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
            let writer = InputQueue::spawn(input_writer(&*pair.master)?);
            Ok::<_, String>((reader, writer))
        })();
        let (reader, writer) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                reap(&mut child);
                return Err(e);
            }
        };
        // Flow-controlled from the start: the page owns this PTY from the moment it asked for it, so even a quiet
        // PTY that later floods stays within the window before the terminal's first write completes.
        let flow = Arc::new(Flow::controlled());
        let session = Session {
            master: Mutex::new(pair.master),
            writer,
            killer: Mutex::new(child.clone_killer()),
            input: self.input_lock(pane),
            pane: pane.to_string(),
            flow: Arc::clone(&flow),
            owner: owner.to_string(),
        };
        Ok(Started { session, reader, child, flow })
    }

    /// Registers a started attachment if `owner` is still the current page, deciding under the lock `claim` takes,
    /// so a reload either retires it or refuses it, never both or neither. Refused: every handle on its PTY (the
    /// master, the input writer, the output reader) is closed first, then its client is killed and reaped, so no
    /// second client or zombie is left and the worker never waits on a client blocked writing to a PTY nobody
    /// reads; the old page, which is gone, gets an error nobody reads. Registered: the session is in the registry
    /// and the rest is handed back for the output pump.
    fn register(&self, owner: &str, started: Started) -> Result<(u32, Pumped), String> {
        let current = self.owner.lock().unwrap();
        // Before any page has claimed (tests, a page whose claim failed) the attachment is taken as it is.
        if current.as_ref().is_some_and(|(current, _)| current != owner) {
            drop(current);
            let Started { session, reader, mut child, flow } = started;
            drop((session, reader, flow));
            // Its own thread: the attach command returns at once whatever the client does on its way out.
            std::thread::spawn(move || reap(&mut child));
            return Err("the page that asked for this terminal was reloaded".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let Started { session, reader, child, flow } = started;
        self.sessions.lock().unwrap().insert(id, Arc::new(session));
        Ok((id, Pumped { reader, child, flow }))
    }

    /// A page instance takes over (only the page's start-up `pty_claim` calls this; attaches never do): every
    /// attachment owned by an earlier one (a document since reloaded) is retired at once. Its `tmux attach` client is killed and its PTY forgotten without waiting for its output pump, which
    /// may be stalled on acknowledgements the old page will never send; the tmux session and its conversation keep
    /// running.
    ///
    /// Claims are ordered by `navigated_at`, the document's navigation start (`performance.timeOrigin`): a claim
    /// from an older document arriving late (two reloads in a row) is refused and changes nothing.
    pub fn claim(&self, owner: &str, navigated_at: f64) -> Result<(), String> {
        let retired: Vec<Arc<Session>> = {
            let mut current = self.owner.lock().unwrap();
            match current.as_ref() {
                Some((id, _)) if id == owner => return Ok(()),
                Some((_, newest)) if *newest > navigated_at => {
                    return Err("an older page asked for the terminals after a newer one loaded".into());
                }
                _ => {}
            }
            *current = Some((owner.to_string(), navigated_at));
            let mut sessions = self.sessions.lock().unwrap();
            let old: Vec<u32> = sessions.iter().filter(|(_, s)| s.owner != owner).map(|(id, _)| *id).collect();
            old.iter().filter_map(|id| sessions.remove(id)).collect()
        };
        for s in retired {
            s.flow.close();
            if let Err(e) = s.killer.lock().unwrap().kill() {
                eprintln!("bca-app: retiring an old page's terminal client: {e}");
            }
        }
        Ok(())
    }

    fn session(&self, id: u32) -> Result<Arc<Session>, String> {
        self.sessions.lock().unwrap().get(&id).cloned().ok_or_else(|| "no such pty".into())
    }

    fn input_lock(&self, pane: &str) -> Arc<PaneGate> {
        self.inputs.lock().unwrap().entry(pane.to_string()).or_default().clone()
    }

    /// Types `data` into the PTY. The caller waits at most `INPUT_WAIT`; a terminal that stopped reading its input
    /// (a wedged `tmux attach`) answers with an error instead. The pane's gate stays held until the bytes are
    /// really written (or the write fails as the terminal closes), so late keys can never land inside a queued
    /// message's composer check, paste and submit.
    pub fn write(&self, id: u32, data: &str) -> Result<(), String> {
        self.write_within(id, data, INPUT_WAIT)
    }

    /// `wait` covers the whole call: waiting for the pane and then for the write share one deadline.
    fn write_within(&self, id: u32, data: &str, wait: Duration) -> Result<(), String> {
        let deadline = Instant::now() + wait;
        let s = self.session(id)?;
        let held = s.input.acquire(wait).ok_or_else(not_taking_input)?;
        if !self.is_current(id, &s) {
            return Err("pty detached while input was waiting".into());
        }
        // Queued with the pane even when no time is left: the bytes keep the pane until they are in.
        s.writer.write(data.as_bytes(), Some(held), deadline.saturating_duration_since(Instant::now()))
    }

    fn is_current(&self, id: u32, s: &Arc<Session>) -> bool {
        self.sessions.lock().unwrap().get(&id).is_some_and(|current| Arc::ptr_eq(current, s))
    }

    /// The page has taken in this PTY's output up to `seq` (see `PtyData::seq`). An unknown id is a terminal that
    /// already ended: nothing waits on its acknowledgements.
    pub fn ack(&self, id: u32, seq: u64) {
        if let Ok(s) = self.session(id) {
            s.flow.ack(seq);
        }
    }

    /// All attachments of a pane share its final composer-check/paste/submit gate.
    /// The registry lock is released before waiting; unrelated panes remain usable. Waits at most `INPUT_WAIT`
    /// for a pane whose terminal is not taking a keystroke.
    pub fn serialize_input<T>(&self, pane: &str, action: impl FnOnce() -> T) -> Result<T, String> {
        let _held = self.input_lock(pane).acquire(INPUT_WAIT).ok_or_else(not_taking_input)?;
        Ok(action())
    }

    /// `serialize_input` without waiting: `None` when the pane is busy, so a caller with other panes to serve
    /// (the agents watcher's queued input) comes back to this one later.
    pub fn try_serialize_input<T>(&self, pane: &str, action: impl FnOnce() -> T) -> Option<T> {
        let _held = self.input_lock(pane).acquire(Duration::ZERO)?;
        Some(action())
    }

    pub fn session_input<T>(&self, id: u32, action: impl FnOnce(&str) -> Result<T, String>) -> Result<T, String> {
        let s = self.session(id)?;
        let _held = s.input.acquire(INPUT_WAIT).ok_or_else(not_taking_input)?;
        if !self.is_current(id, &s) {
            return Err("pty detached while input was waiting".into());
        }
        action(&s.pane)
    }

    pub fn resize(&self, id: u32, size: PtySize) -> Result<(), String> {
        let s = self.session(id)?;
        s.master.lock().unwrap().resize(size).map_err(|e| e.to_string())
    }

    pub fn kill(&self, id: u32) -> Result<(), String> {
        let s = self.sessions.lock().unwrap().remove(&id).ok_or("no such pty")?;
        // Its panel is gone: the pump must not wait for acknowledgements while the client drains and exits.
        s.flow.close();
        s.killer.lock().unwrap().kill().map_err(|e| e.to_string())
    }
}

/// A writer onto the PTY master that does NOT send EOF when dropped.
///
/// `MasterPty::take_writer()` returns a writer whose `Drop` types `"\n"` + the EOF character into the PTY so the
/// child sees end of input. When we close a panel the `tmux attach` client may still be alive for a moment, reads
/// that Enter + Ctrl-D as keystrokes and forwards them to the agent's pane (Ctrl-D twice quits Claude Code).
/// A plain duplicate of the master descriptor writes the same bytes and has no such `Drop`.
#[cfg(unix)]
fn input_writer(master: &dyn MasterPty) -> Result<Box<dyn Write + Send>, String> {
    let fd = master.as_raw_fd().ok_or("pty has no file descriptor")?;
    // SAFETY: `fd` belongs to `master`, which outlives this call; the duplicate is owned by the returned File.
    let owned = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map_err(|e| e.to_string())?;
    Ok(Box::new(File::from(owned)))
}

/// Windows (ConPTY): the writer is the input pipe, whose `Drop` only closes it; no EOF keystrokes are typed.
#[cfg(windows)]
fn input_writer(master: &dyn MasterPty) -> Result<Box<dyn Write + Send>, String> {
    master.take_writer().map_err(|e| e.to_string())
}

/// How long a keystroke or paste waits for the terminal to take it before the caller is told it is stuck.
const INPUT_WAIT: Duration = Duration::from_secs(5);
/// Writes queued behind one that has not finished; more are refused at once.
const INPUT_QUEUE: usize = 64;

type InputJob = (Vec<u8>, SyncSender<std::io::Result<()>>, Option<GateHeld>);

fn not_taking_input() -> String {
    crate::tr("终端没有在接收输入，这次的按键没有送出", "The terminal is not taking input; these keys were not sent").to_string()
}

/// One pane's input gate: whoever holds it is the only one typing into or pasting into that pane. Unlike a
/// `MutexGuard`, the hold (`GateHeld`) can move to another thread, so a write that outlives its caller's wait keeps
/// the pane until the bytes are really in.
#[derive(Default)]
pub(crate) struct PaneGate {
    busy: Mutex<bool>,
    freed: Condvar,
}

pub(crate) struct GateHeld(Arc<PaneGate>);

impl PaneGate {
    /// Takes the gate, waiting at most `wait` for it; `None` when it stayed busy.
    fn acquire(self: &Arc<Self>, wait: Duration) -> Option<GateHeld> {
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

/// Input for one PTY, written in order by its own thread. A write into a PTY blocks while the program on the other
/// end does not read, and the descriptor shares its open file with the output reader, so it cannot be made
/// non-blocking; instead the caller waits a bounded time for its write to finish, while the job carries the
/// pane's gate until it is done.
struct InputQueue {
    jobs: SyncSender<InputJob>,
}

impl InputQueue {
    fn spawn(mut writer: impl Write + Send + 'static) -> Self {
        let (jobs, queue) = sync_channel::<InputJob>(INPUT_QUEUE);
        // Ends once the session (the only sender) is dropped and the queue is drained.
        std::thread::spawn(move || {
            for (bytes, done, held) in queue {
                let result = writer.write_all(&bytes).and_then(|()| writer.flush());
                // The pane is free again only once the bytes are in (or the write failed).
                drop(held);
                let _ = done.send(result);
            }
        });
        InputQueue { jobs }
    }

    /// Queues `bytes` with the pane's gate and waits up to `wait` for them to be written. After a timeout they stay
    /// queued, still holding the gate, and go in, in order, if the terminal starts reading again.
    fn write(&self, bytes: &[u8], held: Option<GateHeld>, wait: Duration) -> Result<(), String> {
        let stuck = || crate::tr("终端没有在接收输入，按键可能稍后才到", "The terminal is not taking input; keys may arrive late").to_string();
        let (done, finished) = sync_channel(1);
        match self.jobs.try_send((bytes.to_vec(), done, held)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err(stuck()),
            Err(TrySendError::Disconnected(_)) => return Err("pty closed".into()),
        }
        match finished.recv_timeout(wait) {
            Ok(result) => result.map_err(|e| e.to_string()),
            Err(RecvTimeoutError::Timeout) => Err(stuck()),
            Err(RecvTimeoutError::Disconnected) => Err("pty closed".into()),
        }
    }
}

/// Reads the PTY on one thread and emits on another, merging what arrives within `COALESCE` of the previous read
/// into one event. A TUI repaint arrives as many small reads; each event is a hop through the main thread into
/// the page, so one per read kept the main thread busy while agents streamed (Orca batches the same way, 2 ms).
const COALESCE: Duration = Duration::from_millis(3);
const MAX_EVENT_BYTES: usize = 64 * 1024;
const READ_BYTES: usize = 16 * 1024;
/// Reads held between the reader and the emitter. When it is full the reader stops reading, the kernel's PTY
/// buffer fills, and the program writing (the `tmux attach` client) waits: output never piles up in this process.
const READ_QUEUE: usize = 8;
/// The most output emitted and not yet acknowledged by the page, never exceeded: the emitter sends only what fits
/// and otherwise waits for the terminal to catch up, however long that takes (the reader pauses meanwhile, and a
/// kill ends the wait). Ten full events: ordinary output never comes near it, and a page that keeps up never waits.
const IN_FLIGHT: u64 = 10 * MAX_EVENT_BYTES as u64;

/// Flow control between the emitter and the page. `sent` counts emitted bytes; the page acknowledges the `seq` of the
/// last event its terminal has written. A `Flow::default()` waits for nothing until its first acknowledgement; the
/// app's PTYs start `controlled`, as if 0 had been acknowledged.
#[derive(Default)]
struct Flow {
    state: Mutex<FlowState>,
    changed: Condvar,
}

#[derive(Default)]
struct FlowState {
    sent: u64,
    acked: Option<u64>,
    closed: bool,
}

impl Flow {
    fn controlled() -> Self {
        Flow { state: Mutex::new(FlowState { acked: Some(0), ..FlowState::default() }), changed: Condvar::new() }
    }

    /// Records `bytes` more emitted; returns the event's `seq`.
    fn sent(&self, bytes: usize) -> u64 {
        let mut s = self.state.lock().unwrap();
        s.sent += bytes as u64;
        s.sent
    }

    fn ack(&self, seq: u64) {
        let mut s = self.state.lock().unwrap();
        let seq = seq.min(s.sent);
        if s.acked.is_none_or(|acked| seq > acked) {
            s.acked = Some(seq);
            self.changed.notify_all();
        }
    }

    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.changed.notify_all();
    }

    /// How many more bytes may be emitted without more than `limit` unacknowledged; `u64::MAX` when nothing is
    /// limited (no flow control yet, or the PTY was killed).
    fn room_now(s: &FlowState, limit: u64) -> u64 {
        match s.acked {
            Some(acked) if !s.closed => limit.saturating_sub(s.sent - acked),
            _ => u64::MAX,
        }
    }

    /// Waits until at least `at_least` bytes fit in the window (for at most `give_up`, if given), and returns the
    /// room there is. `None` when it gave up.
    fn room(&self, limit: u64, at_least: u64, give_up: Option<Duration>) -> Option<u64> {
        let short = |s: &mut FlowState| Self::room_now(s, limit) < at_least;
        let state = self.state.lock().unwrap();
        let state = match give_up {
            None => self.changed.wait_while(state, short).unwrap(),
            Some(limit_time) => {
                let (state, waited) = self.changed.wait_timeout_while(state, limit_time, short).unwrap();
                if waited.timed_out() {
                    return None;
                }
                state
            }
        };
        Some(Self::room_now(&state, limit))
    }
}

/// The next event's bytes: one read, plus whatever follows within `window` of the previous one, up to `max` bytes.
/// `None` once the reader has finished and everything it read was taken.
fn next_batch(reads: &Receiver<Vec<u8>>, window: Duration, max: usize) -> Option<Vec<u8>> {
    let mut batch = reads.recv().ok()?;
    while batch.len() < max {
        match reads.recv_timeout(window) {
            Ok(more) => batch.extend_from_slice(&more),
            Err(_) => break,
        }
    }
    Some(batch)
}

/// Runs until the PTY's output ends: reads on a second thread into a bounded queue, and hands each coalesced,
/// UTF-8-whole piece to `emit` with its `seq`, first waiting while the page is behind.
fn pump_output(mut reader: Box<dyn Read + Send>, flow: &Flow, mut emit: impl FnMut(String, u64)) {
    let (tx, rx) = sync_channel::<Vec<u8>>(READ_QUEUE);
    std::thread::spawn(move || {
        let mut buf = [0u8; READ_BYTES];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // Blocks while the queue is full: the PTY is not read until the emitter catches up.
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut chunker = Utf8Chunker::default();
    let mut send = |data: String| {
        if !data.is_empty() {
            let seq = flow.sent(data.len());
            emit(data, seq);
        }
    };
    // Each piece is sent only once the window has room for all of it: a batch larger than the room left goes out
    // in parts, cut between characters.
    let mut send_within = |data: String| {
        let mut rest = data.as_str();
        while let Some(first) = rest.chars().next() {
            let room = flow.room(IN_FLIGHT, first.len_utf8() as u64, None).unwrap_or(0);
            let mut cut = rest.len().min(usize::try_from(room).unwrap_or(usize::MAX));
            while !rest.is_char_boundary(cut) {
                cut -= 1;
            }
            send(rest[..cut].to_string());
            rest = &rest[cut..];
        }
    };
    // Ends when the reader thread has hit EOF and dropped its sender.
    while let Some(batch) = next_batch(&rx, COALESCE, MAX_EVENT_BYTES) {
        send_within(chunker.push(&batch));
    }
    send_within(chunker.finish());
}

/// Turns a byte stream read in arbitrary chunks into Strings without splitting a
/// multi-byte character: an incomplete trailing sequence is held back until the
/// next chunk completes it. Bytes that can never be valid UTF-8 become U+FFFD.
#[derive(Default)]
struct Utf8Chunker {
    pending: Vec<u8>,
}

impl Utf8Chunker {
    fn push(&mut self, bytes: &[u8]) -> String {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest = &buf[..];
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let (valid, after) = rest.split_at(e.valid_up_to());
                    out.push_str(&String::from_utf8_lossy(valid));
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{FFFD}');
                            rest = &after[n..];
                        }
                        None => {
                            rest = after;
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }

    /// At end of stream, whatever is still held back is a truncated character.
    fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned()
    }
}

#[cfg(all(test, unix))] // Unix fixtures: fake sh agents, file modes
mod tests {
    use super::*;

    #[test]
    fn pane_gate_blocks_same_pane_but_not_other_panes_or_registry() {
        let ptys = Ptys::default();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (same_tx, same_rx) = std::sync::mpsc::channel();
        let (other_tx, other_rx) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            ptys.serialize_input("%1", || {
                threads.spawn(|| {
                    started_tx.send(()).unwrap();
                    ptys.serialize_input("%1", || same_tx.send(()).unwrap()).unwrap();
                });
                started_rx.recv().unwrap();
                threads.spawn(|| {
                    ptys.serialize_input("%2", || other_tx.send(()).unwrap()).unwrap();
                });
                other_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(ptys.sessions.try_lock().is_ok());
                assert!(same_rx.recv_timeout(Duration::from_millis(30)).is_err());
            }).unwrap();
            same_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        });
    }

    #[test]
    fn waiting_paste_keeps_other_keyboard_resize_and_detach_working() {
        let ptys = Ptys::default();
        let mut children = Vec::new();
        for (id, pane) in [(1, "%1"), (2, "%1"), (3, "%2")] {
            let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
            let child = pair.slave.spawn_command(CommandBuilder::new("cat")).unwrap();
            drop(pair.slave);
            let writer = input_writer(&*pair.master).unwrap();
            ptys.sessions.lock().unwrap().insert(id, Arc::new(Session {
                master: Mutex::new(pair.master), writer: InputQueue::spawn(writer),
                killer: Mutex::new(child.clone_killer()), input: ptys.input_lock(pane), pane: pane.to_string(),
                flow: Arc::default(), owner: "page".into(),
            }));
            children.push(child);
        }
        let (same_tx, same_rx) = std::sync::mpsc::channel();
        let (other_tx, other_rx) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            ptys.serialize_input("%1", || {
                threads.spawn(|| { same_tx.send(ptys.write(2, "draft")).unwrap(); });
                threads.spawn(|| {
                    ptys.write(3, "hello").unwrap();
                    ptys.resize(3, PtySize { rows: 30, cols: 90, pixel_width: 0, pixel_height: 0 }).unwrap();
                    ptys.kill(3).unwrap();
                    other_tx.send(()).unwrap();
                });
                other_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(same_rx.recv_timeout(Duration::from_millis(30)).is_err());
            }).unwrap();
            same_rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        });
        for mut child in children { child.kill().ok(); child.wait().ok(); }
    }

    /// Closing our input side must not look like Enter + Ctrl-D to whatever is on the other end.
    /// `cat` quits on Ctrl-D at the start of a line, so it is a reliable detector.
    fn child_survives_dropping(use_input_writer: bool) -> bool {
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut child = pair.slave.spawn_command(CommandBuilder::new("cat")).unwrap();
        drop(pair.slave);
        // Keep reading so the child never blocks on output.
        let mut reader = pair.master.try_clone_reader().unwrap();
        std::thread::spawn(move || while matches!(reader.read(&mut [0u8; 256]), Ok(n) if n > 0) {});
        if use_input_writer {
            drop(input_writer(&*pair.master).unwrap());
        } else {
            drop(pair.master.take_writer().unwrap());
        }
        std::thread::sleep(Duration::from_millis(400));
        let alive = child.try_wait().unwrap().is_none();
        child.kill().ok();
        alive
    }

    #[test]
    fn dropping_our_writer_sends_no_eof_to_the_child() {
        assert!(child_survives_dropping(true));
    }

    #[test]
    fn the_stock_writer_does_send_eof_which_is_why_we_avoid_it() {
        assert!(!child_survives_dropping(false));
    }

    #[test]
    fn every_split_point_of_mixed_text_decodes_intact() {
        let text = "echo 你好 bca — 😀 café\r\n";
        let bytes = text.as_bytes();
        for cut in 0..=bytes.len() {
            let mut c = Utf8Chunker::default();
            let mut out = c.push(&bytes[..cut]);
            out += &c.push(&bytes[cut..]);
            out += &c.finish();
            assert_eq!(out, text, "split at byte {cut}");
        }
    }

    #[test]
    fn one_byte_at_a_time_decodes_intact() {
        let text = "汉字输出 ok";
        let mut c = Utf8Chunker::default();
        let mut out = String::new();
        for b in text.as_bytes() {
            out += &c.push(&[*b]);
        }
        assert_eq!(out, text);
    }

    #[test]
    fn incomplete_tail_is_held_back_not_replaced() {
        let mut c = Utf8Chunker::default();
        assert_eq!(c.push(&"你".as_bytes()[..2]), "");
        assert_eq!(c.push(&"你".as_bytes()[2..]), "你");
    }

    #[test]
    fn invalid_bytes_become_replacement_and_stream_continues() {
        let mut c = Utf8Chunker::default();
        assert_eq!(c.push(b"a\xffb"), "a\u{FFFD}b");
        // A lead byte followed by a non-continuation byte is invalid, not pending.
        assert_eq!(c.push(b"\xe4\xbdx"), "\u{FFFD}x");
    }

    #[test]
    fn truncated_character_at_eof_is_flushed_as_replacement() {
        let mut c = Utf8Chunker::default();
        assert_eq!(c.push(&"你".as_bytes()[..1]), "");
        assert_eq!(c.finish(), "\u{FFFD}");
    }
}

#[cfg(all(test, unix))]
mod backpressure {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{channel, Sender};

    /// Endless-looking output of `total` bytes, counting how much has been read so far.
    struct Flood {
        left: usize,
        read: Arc<AtomicUsize>,
    }

    impl Read for Flood {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.left);
            buf[..n].fill(b'x');
            self.left -= n;
            self.read.fetch_add(n, Ordering::SeqCst);
            Ok(n)
        }
    }

    #[test]
    fn a_flood_is_not_read_ahead_of_a_page_that_has_fallen_behind() {
        const TOTAL: usize = 16 * 1024 * 1024;
        let read = Arc::new(AtomicUsize::new(0));
        let flow = Arc::new(Flow::default());
        // The page has acknowledged once (it does flow control) and then stops keeping up.
        flow.ack(0);
        let emitted = Arc::new(AtomicUsize::new(0));
        let pump = {
            let (reader, flow, emitted) = (Flood { left: TOTAL, read: read.clone() }, flow.clone(), emitted.clone());
            std::thread::spawn(move || {
                let mut last = 0;
                pump_output(Box::new(reader), &flow, |data, seq| {
                    assert_eq!(seq, last + data.len() as u64);
                    last = seq;
                    emitted.fetch_add(data.len(), Ordering::SeqCst);
                });
            })
        };
        std::thread::sleep(Duration::from_millis(300));
        // Emitted: up to the window; read: that plus one batch being cut and what the bounded queue and reader hold.
        let bound = IN_FLIGHT as usize + MAX_EVENT_BYTES + (READ_QUEUE + 2) * READ_BYTES;
        let (got, out) = (read.load(Ordering::SeqCst), emitted.load(Ordering::SeqCst));
        assert!(out <= IN_FLIGHT as usize, "emitted {out} without acknowledgement");
        assert!(got <= bound, "read {got} bytes ahead of a page that is behind (bound {bound})");
        assert!(got < TOTAL);
        // The page catches up: the rest comes through, every byte once.
        let catch_up = {
            let flow = flow.clone();
            std::thread::spawn(move || while !pump.is_finished() {
                flow.ack(u64::MAX);
                std::thread::sleep(Duration::from_millis(1));
            })
        };
        catch_up.join().unwrap();
        assert_eq!(read.load(Ordering::SeqCst), TOTAL);
        assert_eq!(emitted.load(Ordering::SeqCst), TOTAL);
    }

    /// Output that starts after a quiet spell.
    struct QuietThenFlood(Flood, bool);

    impl Read for QuietThenFlood {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.1 {
                self.1 = true;
                std::thread::sleep(Duration::from_millis(100));
            }
            self.0.read(buf)
        }
    }

    #[test]
    fn a_stalled_page_never_has_more_than_the_window_unacknowledged_and_everything_flows_after() {
        const TOTAL: usize = 2 * 1024 * 1024;
        let read = Arc::new(AtomicUsize::new(0));
        // As `Ptys::spawn` makes it: no acknowledgement has arrived yet, and none will for over two old stall periods.
        let flow = Arc::new(Flow::controlled());
        let emitted = Arc::new(AtomicUsize::new(0));
        let pump = {
            let (reader, flow, emitted) = (QuietThenFlood(Flood { left: TOTAL, read: read.clone() }, false), flow.clone(), emitted.clone());
            std::thread::spawn(move || {
                let mut last = 0;
                pump_output(Box::new(reader), &flow, |data, seq| {
                    assert_eq!(seq, last + data.len() as u64);
                    last = seq;
                    emitted.fetch_add(data.len(), Ordering::SeqCst);
                });
            })
        };
        let stalled = Instant::now();
        let mut most = 0;
        while stalled.elapsed() < Duration::from_millis(4500) {
            most = most.max(emitted.load(Ordering::SeqCst));
            assert!(most <= IN_FLIGHT as usize, "{most} bytes delivered and unacknowledged at {:?}", stalled.elapsed());
            std::thread::sleep(Duration::from_millis(20));
        }
        // The window filled exactly, the reader paused, and the pump is still alive.
        assert_eq!(most, IN_FLIGHT as usize);
        assert!(read.load(Ordering::SeqCst) < TOTAL, "the reader kept reading for a stalled page");
        assert!(!pump.is_finished());
        // The terminal writes again: everything comes through, once, and the output ends normally.
        while !pump.is_finished() {
            flow.ack(u64::MAX);
            std::thread::sleep(Duration::from_millis(1));
        }
        pump.join().unwrap();
        assert_eq!(read.load(Ordering::SeqCst), TOTAL);
        assert_eq!(emitted.load(Ordering::SeqCst), TOTAL);
    }

    #[test]
    fn a_batch_bigger_than_the_room_left_is_cut_between_characters() {
        // Room for 5 bytes: "ab" then half of a 4-byte character would overshoot, so only "ab你" (5 bytes) goes.
        let flow = Arc::new(Flow::controlled());
        flow.sent(IN_FLIGHT as usize - 5);
        let pieces = Arc::new(Mutex::new(Vec::new()));
        let pump = {
            let (flow, pieces) = (flow.clone(), pieces.clone());
            let reader: Box<dyn Read + Send> = Box::new(std::io::Cursor::new("ab你😀z".as_bytes().to_vec()));
            std::thread::spawn(move || pump_output(reader, &flow, |data, _| pieces.lock().unwrap().push(data)))
        };
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*pieces.lock().unwrap(), ["ab你"]);
        flow.ack(u64::MAX);
        pump.join().unwrap();
        assert_eq!(pieces.lock().unwrap().concat(), "ab你😀z");
    }

    #[test]
    fn nothing_waits_until_the_page_first_acknowledges() {
        let flow = Flow::default();
        flow.sent(10 * IN_FLIGHT as usize);
        assert_eq!(flow.room(IN_FLIGHT, 1, Some(Duration::from_secs(5))), Some(u64::MAX));
        flow.ack(0);
        assert_eq!(flow.room(IN_FLIGHT, 1, Some(Duration::from_millis(50))), None, "behind after the first acknowledgement");
    }

    #[test]
    fn an_acknowledgement_or_a_kill_releases_the_waiting_emitter() {
        for release in [|f: &Flow| f.ack(u64::MAX), |f: &Flow| f.close()] {
            let flow = Arc::new(Flow::default());
            flow.sent(2 * IN_FLIGHT as usize);
            flow.ack(0);
            let waiter = { let flow = flow.clone(); std::thread::spawn(move || flow.room(IN_FLIGHT, 1, None)) };
            std::thread::sleep(Duration::from_millis(30));
            release(&flow);
            assert!(waiter.join().unwrap().is_some_and(|room| room > 0));
        }
        // An acknowledgement past what was sent, or an older one, cannot open the window wider than real.
        let flow = Flow::default();
        flow.sent(100);
        flow.ack(1_000_000);
        flow.ack(5);
        flow.sent(IN_FLIGHT as usize);
        assert_eq!(flow.room(IN_FLIGHT, 1, Some(Duration::from_millis(10))), None);
    }

    #[test]
    fn reads_close_together_become_one_event_up_to_the_cap() {
        let (tx, rx) = sync_channel(READ_QUEUE);
        for _ in 0..3 { tx.send(vec![b'a'; 1000]).unwrap(); }
        assert_eq!(next_batch(&rx, Duration::from_millis(50), MAX_EVENT_BYTES).unwrap().len(), 3000);
        for _ in 0..5 { tx.send(vec![b'b'; 1000]).unwrap(); }
        // The cap ends an event; the rest starts the next one.
        assert_eq!(next_batch(&rx, Duration::from_millis(50), 2500).unwrap().len(), 3000);
        assert_eq!(next_batch(&rx, Duration::from_millis(50), 2500).unwrap().len(), 2000);
        drop(tx);
        assert_eq!(next_batch(&rx, Duration::from_millis(50), MAX_EVENT_BYTES), None);
    }

    /// A terminal that has stopped reading: each write waits until the test lets it through.
    struct Stuck(std::sync::mpsc::Receiver<()>, Sender<Vec<u8>>);

    impl Write for Stuck {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.recv().ok();
            self.1.send(buf.to_vec()).ok();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }

    #[test]
    fn a_stuck_terminal_answers_in_bounded_time_and_keeps_the_order() {
        let (release, held) = channel();
        let (wrote, written) = channel();
        let queue = InputQueue::spawn(Stuck(held, wrote));
        let started = Instant::now();
        assert!(queue.write(b"first", None, Duration::from_millis(50)).is_err());
        assert!(queue.write(b"second", None, Duration::from_millis(50)).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        // The terminal reads again: what was typed goes in once, in order.
        for _ in 0..3 { release.send(()).unwrap(); }
        assert_eq!(queue.write(b"third", None, Duration::from_secs(2)), Ok(()));
        let got: Vec<Vec<u8>> = written.try_iter().collect();
        assert_eq!(got, [b"first".to_vec(), b"second".to_vec(), b"third".to_vec()]);
    }

    #[test]
    fn a_full_input_queue_refuses_at_once() {
        let (_release, held) = channel();
        let (wrote, _written) = channel();
        let queue = InputQueue::spawn(Stuck(held, wrote));
        // One write is in progress, INPUT_QUEUE wait behind it.
        for _ in 0..=INPUT_QUEUE { let _ = queue.write(b"k", None, Duration::from_millis(1)); }
        let started = Instant::now();
        assert!(queue.write(b"k", None, Duration::from_secs(5)).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn waiting_for_the_pane_and_for_the_write_share_one_allowance() {
        let ptys = Ptys::default();
        let (_release, held) = channel();
        let (wrote, _written) = channel();
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut child = pair.slave.spawn_command(CommandBuilder::new("cat")).unwrap();
        drop(pair.slave);
        ptys.sessions.lock().unwrap().insert(1, Arc::new(Session {
            master: Mutex::new(pair.master), writer: InputQueue::spawn(Stuck(held, wrote)),
            killer: Mutex::new(child.clone_killer()), input: ptys.input_lock("%7"), pane: "%7".into(), flow: Arc::default(), owner: "page".into(),
        }));
        std::thread::scope(|threads| {
            let (holding, held_now) = channel();
            let ptys = &ptys;
            threads.spawn(move || ptys.serialize_input("%7", || {
                holding.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(80));
            }).unwrap());
            held_now.recv().unwrap();
            let started = Instant::now();
            assert!(ptys.write_within(1, "k", Duration::from_millis(120)).is_err());
            let took = started.elapsed();
            assert!(took < Duration::from_millis(170), "one keystroke took {took:?} of a 120 ms allowance");
        });
        child.kill().ok();
        child.wait().ok();
    }

    #[test]
    fn a_timed_out_write_never_lands_inside_another_holders_critical_section() {
        let ptys = Ptys::default();
        let (release, held) = channel();
        let (wrote, written) = channel();
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut child = pair.slave.spawn_command(CommandBuilder::new("cat")).unwrap();
        drop(pair.slave);
        ptys.sessions.lock().unwrap().insert(1, Arc::new(Session {
            master: Mutex::new(pair.master), writer: InputQueue::spawn(Stuck(held, wrote)),
            killer: Mutex::new(child.clone_killer()), input: ptys.input_lock("%9"), pane: "%9".into(), flow: Arc::default(), owner: "page".into(),
        }));
        // The keystroke's caller gives up; its bytes are still on their way and keep the pane.
        assert!(ptys.write_within(1, "typed", Duration::from_millis(50)).is_err());
        // The agents watcher defers this pane and still serves another.
        assert_eq!(ptys.try_serialize_input("%9", || ()), None);
        assert_eq!(ptys.try_serialize_input("%8", || "served"), Some("served"));
        let written = Mutex::new(written);
        let landed = || written.lock().unwrap().try_iter().count();
        std::thread::scope(|threads| {
            // A queued paste waits for the pane: whatever the late keystroke does, it is not inside this section.
            let section = threads.spawn(|| ptys.serialize_input("%9", || {
                let at_entry = landed();
                std::thread::sleep(Duration::from_millis(50));
                (at_entry, landed())
            }).unwrap());
            std::thread::sleep(Duration::from_millis(50));
            release.send(()).unwrap();
            let (at_entry, during) = section.join().unwrap();
            assert_eq!(at_entry, 1, "the late keystroke had landed before the section began");
            assert_eq!(during, 0, "nothing landed inside the section");
        });
        child.kill().ok();
        child.wait().ok();
    }
}

#[cfg(all(test, unix))]
mod owners {
    use super::*;

    fn attach(ptys: &Ptys, id: u32, owner: &str, program: &str, args: &[&str]) -> Box<dyn portable_pty::Child + Send + Sync> {
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let writer = InputQueue::spawn(input_writer(&*pair.master).unwrap());
        ptys.sessions.lock().unwrap().insert(id, Arc::new(Session {
            master: Mutex::new(pair.master), writer, killer: Mutex::new(child.clone_killer()),
            input: ptys.input_lock("%1"), pane: "%1".into(), flow: Arc::new(Flow::controlled()), owner: owner.into(),
        }));
        child
    }

    fn exits(child: &mut Box<dyn portable_pty::Child + Send + Sync>) -> bool {
        (0..200).any(|_| child.try_wait().unwrap().is_some() || { std::thread::sleep(Duration::from_millis(10)); false })
    }

    #[test]
    fn a_new_page_retires_the_old_pages_attachments_including_a_stalled_one() {
        let ptys = Ptys::default();
        ptys.claim("page-1", 1.0).unwrap();
        let mut quiet = attach(&ptys, 1, "page-1", "cat", &[]);
        let mut stalled = attach(&ptys, 2, "page-1", "cat", &[]);
        // Its page stopped acknowledging with the window full: its pump would wait for good.
        let flow = Arc::clone(&ptys.session(2).unwrap().flow);
        flow.sent(IN_FLIGHT as usize);
        let waiting = { let flow = Arc::clone(&flow); std::thread::spawn(move || flow.room(IN_FLIGHT, 1, None)) };
        // The same page attaching again keeps what it has.
        ptys.claim("page-1", 1.0).unwrap();
        assert_eq!(ptys.sessions.lock().unwrap().len(), 2);
        // The page reloads.
        let started = Instant::now();
        ptys.claim("page-2", 2.0).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "retiring waited on a pump");
        assert!(ptys.sessions.lock().unwrap().is_empty());
        assert!(waiting.join().unwrap().is_some(), "the stalled pump was not released");
        assert!(exits(&mut quiet) && exits(&mut stalled), "an old client is still attached");
        assert!(ptys.write(1, "x").is_err());
    }

    fn start(ptys: &Ptys, owner: &str, program: &str, args: &[&str]) -> Started {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        ptys.start(program, &args, PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }, None, &[], "%1", owner).unwrap()
    }

    #[test]
    fn an_old_pages_attach_finishing_after_a_reload_never_retires_the_new_pages_terminal() {
        let ptys = Ptys::default();
        ptys.claim("old", 1.0).unwrap();
        // The old page asks; its tmux lookup is slow. Meanwhile the page reloads and the new one attaches.
        ptys.claim("new", 2.0).unwrap();
        let (new_id, Pumped { child: mut new_child, .. }) = ptys.register("new", start(&ptys, "new", "cat", &[])).unwrap();
        // The old attach now goes on: it starts its client and tries to register.
        assert!(ptys.register("old", start(&ptys, "old", "cat", &[])).is_err());
        assert_eq!(ptys.sessions.lock().unwrap().keys().copied().collect::<Vec<_>>(), [new_id]);
        assert!(ptys.write(new_id, "still mine").is_ok());
        assert!(new_child.try_wait().unwrap().is_none(), "the new page's client was retired");
        reap(&mut new_child);
    }

    #[test]
    fn an_old_pages_client_started_before_a_reload_is_not_registered_after_it() {
        let ptys = Ptys::default();
        ptys.claim("old", 1.0).unwrap();
        // The old page's client exists, not yet registered, when the reload claims.
        let pending = start(&ptys, "old", "cat", &[]);
        let pid = pending.child.process_id().unwrap();
        ptys.claim("new", 2.0).unwrap();
        assert!(ptys.register("old", pending).is_err());
        // Reaped: the pid soon names no process (not even a zombie).
        let gone = || unsafe { libc::kill(pid as i32, 0) } == -1;
        assert!((0..300).any(|_| gone() || { std::thread::sleep(Duration::from_millis(10)); false }), "the refused client is still there");
        assert!(ptys.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn a_late_claim_from_an_older_document_changes_nothing() {
        let ptys = Ptys::default();
        // Two reloads: the newest document claims first, the one in between is delayed.
        ptys.claim("newest", 3.0).unwrap();
        let (id, Pumped { mut child, .. }) = ptys.register("newest", start(&ptys, "newest", "cat", &[])).unwrap();
        assert!(ptys.claim("between", 2.0).is_err());
        assert!(ptys.write(id, "still here").is_ok());
        assert!(child.try_wait().unwrap().is_none(), "the newest page's client was retired");
        // Its attaches are refused, the newest page's still go in.
        assert!(ptys.register("between", start(&ptys, "between", "cat", &[])).is_err());
        let (second, Pumped { child: mut second_child, .. }) = ptys.register("newest", start(&ptys, "newest", "cat", &[])).unwrap();
        assert_eq!(ptys.sessions.lock().unwrap().len(), 2);
        assert!(ptys.write(second, "x").is_ok());
        reap(&mut child);
        reap(&mut second_child);
    }

    /// With tmux installed: a reload leaves exactly one client, the new page's; the session and what runs in it stay.
    /// The refused client is reaped while its reader is still in hand, as `spawn` holds it.
    #[test]
    fn a_reload_leaves_one_tmux_client_and_keeps_the_session() {
        let Some(tmux) = find_tmux() else { eprintln!("tmux not installed; skipped"); return };
        let socket = format!("bca-owner-test-{}", std::process::id());
        let run = |args: &[&str]| bca::platform::command(&tmux).arg("-L").arg(&socket).args(args).output().unwrap();
        assert!(run(&["new-session", "-d", "-s", "conv", "-x", "200", "-y", "60", "yes bca-output-that-keeps-coming"]).status.success());
        let clients = || String::from_utf8_lossy(&run(&["list-clients"]).stdout).lines().count();
        let settles = |n: usize| (0..300).any(|_| clients() == n || { std::thread::sleep(Duration::from_millis(10)); false });
        let attach_args = ["-L", socket.as_str(), "attach", "-t", "conv"];
        let ptys = Ptys::default();
        ptys.claim("page-1", 1.0).unwrap();
        let (_, Pumped { child: mut old, .. }) = ptys.register("page-1", start(&ptys, "page-1", &tmux, &attach_args)).unwrap();
        assert!(settles(1));
        // The old page has a second attach under way, its client already running, when the page reloads.
        let pending = start(&ptys, "page-1", &tmux, &attach_args);
        assert!(settles(2));
        ptys.claim("page-2", 2.0).unwrap();
        let refused_at = Instant::now();
        assert!(ptys.register("page-1", pending).is_err());
        assert!(refused_at.elapsed() < Duration::from_millis(500), "refusing waited {:?} on the client", refused_at.elapsed());
        let (_, Pumped { child: mut fresh, .. }) = ptys.register("page-2", start(&ptys, "page-2", &tmux, &attach_args)).unwrap();
        assert!(settles(1), "{} clients after the reload", clients());
        assert!((0..200).any(|_| old.try_wait().unwrap().is_some() || { std::thread::sleep(Duration::from_millis(10)); false }));
        assert!(run(&["has-session", "-t", "conv"]).status.success(), "the conversation's session ended");
        reap(&mut fresh);
        run(&["kill-server"]);
    }

    fn find_tmux() -> Option<String> {
        ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"].iter().find(|p| Path::new(p).exists()).map(|p| p.to_string())
    }
}
