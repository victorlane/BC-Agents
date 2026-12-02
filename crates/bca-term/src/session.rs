//! A program running in a PTY and the terminal state its output feeds.
//!
//! Threads: a reader parses PTY output straight into the `Term` and wakes the view (at most one pending wake-up at
//! a time, so a flood of output coalesces into one repaint); a writer owns the PTY's single writer so neither
//! keystrokes nor the terminal's replies ever block the UI thread; a waiter reports the child's exit (ConPTY keeps
//! the output pipe open after the child is gone, so reader EOF alone isn't enough on Windows).

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Osc52, Term};
use alacritty_terminal::vte::ansi::Processor;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

/// Lines of scrollback kept above the screen.
pub const SCROLLBACK_LINES: usize = 10_000;

/// Terminal size in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// What the session's threads tell the view.
pub enum Signal {
    /// New output was parsed into the terminal: repaint.
    Dirty,
    /// An event from the terminal emulator (title, bell, clipboard, colour query…). `PtyWrite` never shows up here:
    /// the listener writes those replies itself.
    Term(Event),
    /// The child exited or the PTY closed.
    Exited,
}

/// Receives the terminal emulator's events on the reader thread.
#[derive(Clone)]
pub struct Listener {
    signals: UnboundedSender<Signal>,
    writes: Sender<Vec<u8>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            // Replies the terminal owes the program (cursor position, device attributes…).
            Event::PtyWrite(text) => {
                let _ = self.writes.send(text.into_bytes());
            }
            Event::Wakeup | Event::MouseCursorDirty => {}
            other => {
                let _ = self.signals.unbounded_send(Signal::Term(other));
            }
        }
    }
}

/// A running program in a PTY (in BC Agents a `tmux attach` client) and the terminal state it feeds.
pub struct Session {
    term: Arc<FairMutex<Term<Listener>>>,
    master: Box<dyn MasterPty + Send>,
    writes: Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    process_id: Option<u32>,
    size: GridSize,
    signals: Option<UnboundedReceiver<Signal>>,
    /// Set while a `Signal::Dirty` is queued and not yet handled; the reader only queues another when it's clear.
    dirty_pending: Arc<AtomicBool>,
}

impl Session {
    /// Starts `program args…` (e.g. `tmux -L bca-app attach -t =claude-x`) in a PTY of `size`.
    pub fn spawn(program: &str, args: &[&str], size: GridSize) -> anyhow::Result<Session> {
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        Self::spawn_command(cmd, size)
    }

    /// Starts `cmd` in a PTY of `size`. `TERM`/`COLORTERM` default to xterm-256color/truecolor and `NO_COLOR` is
    /// dropped unless the command sets them itself.
    pub fn spawn_command(mut cmd: CommandBuilder, size: GridSize) -> anyhow::Result<Session> {
        let pty = native_pty_system().openpty(pty_size(size))?;
        if cmd.get_env("TERM").is_none() {
            cmd.env("TERM", "xterm-256color");
        }
        if cmd.get_env("COLORTERM").is_none() {
            cmd.env("COLORTERM", "truecolor");
        }
        cmd.env_remove("NO_COLOR");
        let mut child = pty.slave.spawn_command(cmd)?;
        // The slave end belongs to the child now; holding it would keep the PTY open after the child exits.
        drop(pty.slave);
        let killer = child.clone_killer();
        let process_id = child.process_id();
        let mut reader = pty.master.try_clone_reader()?;
        let mut writer = pty.master.take_writer()?;

        let (signal_tx, signal_rx) = unbounded::<Signal>();
        let (write_tx, write_rx) = channel::<Vec<u8>>();
        let config = Config { scrolling_history: SCROLLBACK_LINES, osc52: Osc52::CopyPaste, ..Config::default() };
        let listener = Listener { signals: signal_tx.clone(), writes: write_tx.clone() };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener)));
        let dirty_pending = Arc::new(AtomicBool::new(false));

        std::thread::Builder::new().name("bca-term writer".into()).spawn(move || {
            while let Ok(bytes) = write_rx.recv() {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
                // Batch whatever else is already queued into the same flush.
                while let Ok(more) = write_rx.try_recv() {
                    if writer.write_all(&more).is_err() {
                        return;
                    }
                }
                let _ = writer.flush();
            }
        })?;

        let parsed = term.clone();
        let reader_signals = signal_tx.clone();
        let reader_dirty = dirty_pending.clone();
        std::thread::Builder::new().name("bca-term reader".into()).spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        parser.advance(&mut *parsed.lock(), &buf[..n]);
                        if !reader_dirty.swap(true, Ordering::AcqRel) {
                            let _ = reader_signals.unbounded_send(Signal::Dirty);
                        }
                    }
                }
            }
            let _ = reader_signals.unbounded_send(Signal::Exited);
        })?;

        std::thread::Builder::new().name("bca-term waiter".into()).spawn(move || {
            let _ = child.wait();
            let _ = signal_tx.unbounded_send(Signal::Exited);
        })?;

        Ok(Session {
            term,
            master: pty.master,
            writes: write_tx,
            killer,
            process_id,
            size,
            signals: Some(signal_rx),
            dirty_pending,
        })
    }

    /// The terminal state. Lock it briefly: the reader thread parses output under the same lock.
    pub fn term(&self) -> &Arc<FairMutex<Term<Listener>>> {
        &self.term
    }

    /// Queues `bytes` for the program (never blocks).
    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            let _ = self.writes.send(bytes);
        }
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    /// The child's process id, where the platform reports one.
    pub fn process_id(&self) -> Option<u32> {
        self.process_id
    }

    /// Resizes the PTY and the grid. `cell_width`/`cell_height` (pixels) are passed on for programs that ask.
    pub fn resize(&mut self, size: GridSize, cell_width: u16, cell_height: u16) {
        if size == self.size || size.cols < 2 || size.rows < 1 {
            return;
        }
        self.size = size;
        let mut pty = pty_size(size);
        pty.pixel_width = size.cols.saturating_mul(cell_width);
        pty.pixel_height = size.rows.saturating_mul(cell_height);
        let _ = self.master.resize(pty);
        self.term.lock().resize(size);
    }

    /// The signal stream for the view; `None` once taken.
    pub fn take_signals(&mut self) -> Option<UnboundedReceiver<Signal>> {
        self.signals.take()
    }

    /// Marks the queued `Signal::Dirty` as handled, so the reader sends the next one.
    pub fn clear_dirty(&self) {
        self.dirty_pending.store(false, Ordering::Release);
    }

    /// Kills the program (for BC Agents the attach client, not the tmux session it shows).
    pub fn kill(&mut self) {
        let _ = self.killer.kill();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

fn pty_size(size: GridSize) -> PtySize {
    PtySize { rows: size.rows, cols: size.cols, pixel_width: 0, pixel_height: 0 }
}
