//! BC Agents' native terminal view (Phase 0 spike).
//!
//! One conversation's terminal: a `tmux attach` client (psmux on Windows) runs in a PTY, its bytes go straight into
//! an `alacritty_terminal::Term` on a reader thread, and a gpui view paints the grid. No web view and no IPC hop.
//! Replies the terminal owes the program (cursor position for ConPTY's startup query, device attributes, colour
//! queries) go back through the PTY.

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb};
use gpui::{
    App, Context, FocusHandle, Focusable, Font, FontWeight, Hsla, IntoElement, KeyDownEvent, Pixels, Render, SharedString,
    StyledText, TextRun, Window, div, font, prelude::*, px, rgb,
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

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

/// Forwards the terminal's replies to the PTY and tells the view to repaint.
#[derive(Clone)]
pub struct Listener {
    replies: Sender<String>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            let _ = self.replies.send(text);
        }
    }
}

/// A running attach client and the terminal state it feeds.
pub struct Session {
    pub term: Arc<FairMutex<Term<Listener>>>,
    master: Box<dyn MasterPty + Send>,
    /// The PTY's one writer (portable-pty hands out a single one), shared by keystrokes and terminal replies.
    writer: Arc<std::sync::Mutex<Box<dyn Write + Send>>>,
    size: GridSize,
    /// One message per batch of output: the view repaints.
    pub dirty: Receiver<()>,
}

impl Session {
    /// Starts `program args…` (e.g. `tmux -L bca-app attach -t =claude-x`) in a PTY of `size`.
    pub fn spawn(program: &str, args: &[&str], size: GridSize) -> anyhow::Result<Session> {
        let pty = native_pty_system().openpty(PtySize { rows: size.rows, cols: size.cols, pixel_width: 0, pixel_height: 0 })?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env_remove("NO_COLOR");
        let _child = pty.slave.spawn_command(cmd)?;
        let mut reader = pty.master.try_clone_reader()?;
        let writer = Arc::new(std::sync::Mutex::new(pty.master.take_writer()?));

        let (reply_tx, reply_rx) = channel::<String>();
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &size, Listener { replies: reply_tx })));
        let (dirty_tx, dirty_rx) = channel();

        // Replies the terminal owes the program, written from their own thread so a full PTY never blocks parsing.
        let reply_writer = writer.clone();
        std::thread::spawn(move || {
            while let Ok(text) = reply_rx.recv() {
                let mut w = reply_writer.lock().unwrap_or_else(|e| e.into_inner());
                let _ = w.write_all(text.as_bytes());
                let _ = w.flush();
            }
        });

        let parsed = term.clone();
        std::thread::spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        parser.advance(&mut *parsed.lock(), &buf[..n]);
                        let _ = dirty_tx.send(());
                    }
                }
            }
        });

        Ok(Session { term, master: pty.master, writer, size, dirty: dirty_rx })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    pub fn resize(&mut self, size: GridSize) {
        if size == self.size || size.cols < 2 || size.rows < 1 {
            return;
        }
        self.size = size;
        let _ = self.master.resize(PtySize { rows: size.rows, cols: size.cols, pixel_width: 0, pixel_height: 0 });
        self.term.lock().resize(size);
    }
}

/// The 256-colour palette: 16 named colours (a dark-terminal set), the 6×6×6 cube, 24 greys.
fn palette(i: u8) -> Rgb {
    const NAMED: [u32; 16] = [
        0x1d1f21, 0xe5645f, 0x4fb477, 0xe0a84a, 0x5b9cf5, 0xc678dd, 0x56b6c2, 0xc5c8c6, //
        0x5f636c, 0xff7b72, 0x7ee2a0, 0xf0c25a, 0x8ab8ff, 0xd8a2f0, 0x80d4dc, 0xffffff,
    ];
    let hex = match i {
        0..=15 => NAMED[i as usize],
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0u32 } else { 55 + 40 * v as u32 };
            (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
        }
        _ => {
            let g = 8 + 10 * (i as u32 - 232);
            (g << 16) | (g << 8) | g
        }
    };
    Rgb { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8 }
}

/// Colours the view paints with.
#[derive(Clone, Copy)]
pub struct TermTheme {
    pub background: Rgb,
    pub foreground: Rgb,
}

impl Default for TermTheme {
    fn default() -> Self {
        TermTheme { background: Rgb { r: 0x0e, g: 0x15, b: 0x11 }, foreground: Rgb { r: 0xe9, g: 0xef, b: 0xe9 } }
    }
}

fn resolve(color: Color, theme: &TermTheme, colors: &alacritty_terminal::term::color::Colors) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => colors[i as usize].unwrap_or_else(|| palette(i)),
        Color::Named(NamedColor::Foreground) => colors[NamedColor::Foreground].unwrap_or(theme.foreground),
        Color::Named(NamedColor::Background) => colors[NamedColor::Background].unwrap_or(theme.background),
        Color::Named(n) => {
            let i = n as usize;
            if i < 16 { colors[i].unwrap_or_else(|| palette(i as u8)) } else { theme.foreground }
        }
    }
}

fn hsla(c: Rgb) -> Hsla {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

/// The gpui view of one terminal session.
pub struct TerminalView {
    session: Session,
    focus: FocusHandle,
    theme: TermTheme,
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    cell_width: Option<Pixels>,
}

impl TerminalView {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        // Repaint when output arrives: the reader thread signals, a foreground task drains the signals.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                let Some(alive) = this.upgrade() else { break };
                let changed = alive.update(cx, |view, cx| {
                    let mut any = false;
                    while view.session.dirty.try_recv().is_ok() {
                        any = true;
                    }
                    if any {
                        cx.notify();
                    }
                    any
                });
                if changed.is_err() {
                    break;
                }
            }
        })
        .detach();
        let family = if cfg!(windows) { "Cascadia Mono" } else { "SF Mono" };
        TerminalView {
            session,
            focus,
            theme: TermTheme::default(),
            font: font(family),
            font_size: px(14.),
            line_height: px(19.),
            cell_width: None,
        }
    }

    fn cell_width(&mut self, window: &Window) -> Pixels {
        if let Some(w) = self.cell_width {
            return w;
        }
        let ts = window.text_system();
        let id = ts.resolve_font(&self.font);
        let w = ts.advance(id, self.font_size, 'M').map(|s| s.width).unwrap_or(px(8.4));
        self.cell_width = Some(w);
        w
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        // Windows Terminal's keys: Ctrl+Shift+C copies, Ctrl+V / Ctrl+Shift+V paste (see the web UI's terminal.ts).
        if m.control && ks.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                let bracketed = self.session.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
                let mut out = Vec::new();
                if bracketed {
                    out.extend_from_slice(b"\x1b[200~");
                }
                out.extend_from_slice(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
                if bracketed {
                    out.extend_from_slice(b"\x1b[201~");
                }
                self.session.write(&out);
            }
            return;
        }
        if let Some(bytes) = key_bytes(&ks.key, ks.key_char.as_deref(), m.control, m.alt, m.shift) {
            self.session.write(&bytes);
        }
    }
}

/// What a key sends to the program, xterm style. `None` for keys the terminal leaves alone.
pub fn key_bytes(key: &str, key_char: Option<&str>, control: bool, alt: bool, shift: bool) -> Option<Vec<u8>> {
    let seq = |s: &str| Some(s.as_bytes().to_vec());
    let mut out = match key {
        "enter" => seq("\r"),
        "backspace" => seq("\x7f"),
        "tab" if shift => seq("\x1b[Z"),
        "tab" => seq("\t"),
        "escape" => seq("\x1b"),
        "up" => seq("\x1b[A"),
        "down" => seq("\x1b[B"),
        "right" => seq("\x1b[C"),
        "left" => seq("\x1b[D"),
        "home" => seq("\x1b[H"),
        "end" => seq("\x1b[F"),
        "pageup" => seq("\x1b[5~"),
        "pagedown" => seq("\x1b[6~"),
        "delete" => seq("\x1b[3~"),
        "space" if control => Some(vec![0]),
        k if control && k.len() == 1 => {
            let c = k.as_bytes()[0].to_ascii_lowercase();
            if c.is_ascii_lowercase() { Some(vec![c - b'a' + 1]) } else { None }
        }
        _ => key_char.map(|s| s.as_bytes().to_vec()),
    }?;
    if alt && !out.starts_with(b"\x1b") {
        out.insert(0, 0x1b);
    }
    Some(out)
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cell_w = self.cell_width(window);
        // Fit the grid to the window.
        let viewport = window.viewport_size();
        let cols = ((viewport.width - px(24.)) / cell_w).floor().max(20.) as u16;
        let rows = ((viewport.height - px(24.)) / self.line_height).floor().max(5.) as u16;
        self.session.resize(GridSize { cols, rows });

        let theme = self.theme;
        let term = self.session.term.lock();
        let content = term.renderable_content();
        let colors = content.colors;
        let cursor = content.cursor.point;
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR);
        let screen = term.screen_lines();
        let columns = term.columns();

        let mut lines: Vec<(String, Vec<TextRun>)> = Vec::with_capacity(screen);
        for row in 0..screen {
            let line = Line(row as i32 - content.display_offset as i32);
            let mut text = String::with_capacity(columns);
            let mut runs: Vec<TextRun> = Vec::new();
            for col in 0..columns {
                let cell = &term.grid()[Point::new(line, Column(col))];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let (mut fg, mut bg) = (resolve(cell.fg, &theme, colors), resolve(cell.bg, &theme, colors));
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let at_cursor = show_cursor && cursor.line == line && cursor.column.0 == col;
                if at_cursor {
                    std::mem::swap(&mut fg, &mut bg);
                    if fg == bg {
                        bg = theme.foreground;
                        fg = theme.background;
                    }
                }
                let ch = if cell.c == '\0' { ' ' } else { cell.c };
                let start = text.len();
                text.push(ch);
                let len = text.len() - start;
                let mut f = self.font.clone();
                if cell.flags.contains(Flags::BOLD) {
                    f.weight = FontWeight::BOLD;
                }
                let background = (bg != theme.background).then(|| hsla(bg));
                let dim = cell.flags.contains(Flags::DIM);
                let mut color = hsla(fg);
                if dim {
                    color.a = 0.6;
                }
                match runs.last_mut() {
                    Some(last) if last.font == f && last.color == color && last.background_color == background => last.len += len,
                    _ => runs.push(TextRun { len, font: f, color, background_color: background, underline: None, strikethrough: None }),
                }
            }
            lines.push((text, runs));
        }
        drop(term);

        div()
            .id("terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .p(px(12.))
            .bg(hsla(theme.background))
            .font_family(self.font.family.clone())
            .text_size(self.font_size)
            .line_height(self.line_height)
            .children(lines.into_iter().map(|(text, runs)| {
                div().h(self.line_height).whitespace_nowrap().child(StyledText::new(SharedString::from(text)).with_runs(runs))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_send_what_xterm_sends() {
        assert_eq!(key_bytes("enter", None, false, false, false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes("c", Some("c"), true, false, false), Some(vec![3]), "Ctrl+C interrupts");
        assert_eq!(key_bytes("tab", None, false, false, true), Some(b"\x1b[Z".to_vec()));
        assert_eq!(key_bytes("up", None, false, false, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes("x", Some("x"), false, true, false), Some(b"\x1bx".to_vec()), "Alt prefixes Esc");
        assert_eq!(key_bytes("a", Some("中"), false, false, false), Some("中".as_bytes().to_vec()));
        assert_eq!(key_bytes("shift", None, false, false, true), None);
    }

    #[test]
    fn palette_has_the_cube_and_greys() {
        assert_eq!(palette(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(palette(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(palette(232), Rgb { r: 8, g: 8, b: 8 });
    }
}
