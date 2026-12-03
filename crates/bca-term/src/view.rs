//! The gpui view of one terminal session: keyboard, IME, mouse, clipboard, links and the session's events.

use crate::element::TerminalElement;
use crate::keys::{KeyMods, encode_key};
use crate::layout::FrameLayout;
use crate::links;
use crate::mouse::{MouseAction, MouseButtonCode, normal_report, sgr_report};
use crate::session::{GridSize, Session, Signal};
use crate::theme::TermTheme;
use alacritty_terminal::event::{Event, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use futures::StreamExt;
use gpui::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font, IntoElement, KeyDownEvent,
    Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, Task, UTF16Selection, Window, div, font, point, prelude::*, px, size,
};
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the element's size must stay put before the PTY is resized (a drag of a split pane resizes once).
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(40);

/// Lines the platforms report per wheel notch (the Windows default; macOS line deltas are similar).
const LINES_PER_NOTCH: f32 = 3.;

/// What a terminal view tells its host (`cx.subscribe(&view, |_, _, event: &TerminalEvent, _| …)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The program set the title (OSC 0/2); an empty string when it reset it.
    Title(String),
    /// BEL.
    Bell,
    /// The program exited (for an attach client: it detached or the session ended).
    Exited,
}

/// Cell size in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub width: Pixels,
    pub height: Pixels,
    /// The main font's ascent and descent at this size. Every piece of text is painted with these, so a piece that
    /// holds a fallback-font glyph (box drawing, symbols, emoji) sits on the same baseline as its neighbours.
    pub ascent: Pixels,
    pub descent: Pixels,
}

/// Where the last frame put the grid.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    /// Top-left corner of cell (0, 0).
    pub origin: Point<Pixels>,
    pub cell: CellMetrics,
    pub rows: usize,
    pub cols: usize,
    pub bounds: Bounds<Pixels>,
}

impl Geometry {
    /// The viewport cell under `position` (clamped to the grid) and which half of it.
    pub fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, Side) {
        let x = (position.x - self.origin.x) / self.cell.width;
        let y = (position.y - self.origin.y) / self.cell.height;
        let col = x.floor().clamp(0., self.cols.saturating_sub(1) as f32) as usize;
        let row = y.floor().clamp(0., self.rows.saturating_sub(1) as f32) as usize;
        let side = if x < 0. {
            Side::Left
        } else if x >= self.cols as f32 || x - col as f32 >= 0.5 {
            Side::Right
        } else {
            Side::Left
        };
        (row, col, side)
    }

    pub fn cell_bounds(&self, row: usize, col: usize, cells: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(self.origin.x + self.cell.width * col as f32, self.origin.y + self.cell.height * row as f32),
            size(self.cell.width * cells as f32, self.cell.height),
        )
    }
}

/// The link under the mouse while Ctrl (Cmd on macOS) is held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HoveredLink {
    pub range: RangeInclusive<GridPoint>,
    pub target: String,
}

/// Called after each painted frame with its layout and the paint time (benchmarks, probes).
pub type PaintHook = Box<dyn FnMut(&FrameLayout, Instant)>;

/// Time spent on the last frame, for benchmarks.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTiming {
    /// Grid → chunks (under the terminal lock).
    pub layout: Duration,
    /// Text shaping.
    pub shape: Duration,
    /// Emitting quads and glyphs.
    pub paint: Duration,
}

/// The gpui view of one terminal session.
pub struct TerminalView {
    pub(crate) session: Session,
    pub(crate) focus: FocusHandle,
    pub(crate) theme: TermTheme,
    pub(crate) font: Font,
    pub(crate) font_size: Pixels,
    pub(crate) line_height: Option<Pixels>,
    pub(crate) padding: Pixels,
    pub(crate) metrics: Option<CellMetrics>,
    pub(crate) geometry: Option<Geometry>,
    on_open: Option<Rc<dyn Fn(String)>>,

    /// IME composition shown at the cursor, and the selection inside it (UTF-16).
    pub(crate) marked_text: String,
    marked_selection: Option<Range<usize>>,

    selecting: bool,
    mouse_position: Option<Point<Pixels>>,
    reported_cell: Option<(usize, usize)>,
    reported_button: Option<MouseButtonCode>,
    scroll_remainder: f32,
    pub(crate) hovered_link: Option<HoveredLink>,

    exited: bool,
    sized: bool,
    pending_resize: Option<GridSize>,
    resize_task: Option<Task<()>>,
    _signals: Task<()>,
    _subscriptions: Vec<gpui::Subscription>,

    pub(crate) paint_hook: Option<PaintHook>,
    pub(crate) last_frame: FrameTiming,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    /// A view of `session`. Focuses itself; repaints whenever the session produces output.
    pub fn new(mut session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut signals = session.take_signals().expect("a session's signals feed exactly one view");
        let signals_task = cx.spawn(async move |this, cx| {
            while let Some(first) = signals.next().await {
                let mut batch = vec![first];
                while let Ok(more) = signals.try_recv() {
                    batch.push(more);
                }
                if this.update(cx, |view, cx| view.handle_signals(batch, cx)).is_err() {
                    break;
                }
            }
        });
        let subscriptions = vec![
            cx.on_focus_in(&focus, window, |view, window, cx| view.report_focus(window.is_window_active(), cx)),
            cx.on_focus_out(&focus, window, |view, _, _, cx| view.report_focus(false, cx)),
            cx.observe_window_activation(window, |view, window, cx| {
                let focused = view.focus.is_focused(window) && window.is_window_active();
                view.report_focus(focused, cx);
            }),
        ];
        let family = if cfg!(windows) {
            "Cascadia Mono"
        } else if cfg!(target_os = "macos") {
            // SF Mono ships inside Terminal.app, not as a system font; Menlo is on every Mac.
            if window.text_system().all_font_names().iter().any(|name| name == "SF Mono") { "SF Mono" } else { "Menlo" }
        } else {
            "monospace"
        };
        TerminalView {
            session,
            focus,
            theme: TermTheme::default(),
            font: font(family),
            font_size: px(14.),
            line_height: None,
            padding: px(12.),
            metrics: None,
            geometry: None,
            on_open: None,
            marked_text: String::new(),
            marked_selection: None,
            selecting: false,
            mouse_position: None,
            reported_cell: None,
            reported_button: None,
            scroll_remainder: 0.,
            hovered_link: None,
            exited: false,
            sized: false,
            pending_resize: None,
            resize_task: None,
            _signals: signals_task,
            _subscriptions: subscriptions,
            paint_hook: None,
            last_frame: FrameTiming::default(),
        }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    pub fn theme(&self) -> &TermTheme {
        &self.theme
    }

    /// Default colours and the 16-colour palette.
    pub fn set_theme(&mut self, theme: TermTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// Font family and size; `line_height` `None` derives it from the size.
    pub fn set_font(
        &mut self,
        family: impl Into<gpui::SharedString>,
        size: Pixels,
        line_height: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.font = font(family);
        self.font_size = size;
        self.line_height = line_height;
        self.metrics = None;
        cx.notify();
    }

    /// Space between the element's edge and the grid.
    pub fn set_padding(&mut self, padding: Pixels, cx: &mut Context<Self>) {
        self.padding = padding;
        cx.notify();
    }

    /// Called with a URL or file path (`path:line:col` kept as printed) when the user Ctrl/Cmd-clicks a link.
    pub fn set_on_open(&mut self, on_open: impl Fn(String) + 'static) {
        self.on_open = Some(Rc::new(on_open));
    }

    pub fn is_exited(&self) -> bool {
        self.exited
    }

    /// Cell size of the last frame (`None` before the first paint).
    pub fn cell_metrics(&self) -> Option<CellMetrics> {
        self.metrics
    }

    /// Sends text to the program as if typed (scrolls to the bottom, clears the selection).
    pub fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.send_input(text.as_bytes().to_vec(), cx);
    }

    /// Pastes `text`, bracketed when the program enabled bracketed paste.
    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let bracketed = self.session.term().lock().mode().contains(TermMode::BRACKETED_PASTE);
        self.send_input(paste_bytes(text, bracketed), cx);
    }

    pub fn has_selection(&self) -> bool {
        self.session.term().lock().selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// The selected text, if any.
    pub fn selection_text(&self) -> Option<String> {
        self.session.term().lock().selection_to_string().filter(|s| !s.is_empty())
    }

    /// Copies the selection to the clipboard; false when nothing is selected.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        match self.selection_text() {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            None => false,
        }
    }

    /// Selects everything: the scrollback and the screen (Edit > Select All).
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut term = self.session.term().lock();
        let (top, bottom, last) = (term.topmost_line(), term.bottommost_line(), term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, GridPoint::new(top, Column(0)), Side::Left);
        selection.update(GridPoint::new(bottom, last), Side::Right);
        term.selection = Some(selection);
        drop(term);
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.session.term().lock().selection.take().is_some() {
            cx.notify();
        }
    }

    /// Scrolls the scrollback by `lines` (positive: back in history).
    pub fn scroll_lines(&mut self, lines: i32, cx: &mut Context<Self>) {
        self.session.term().lock().scroll_display(Scroll::Delta(lines));
        cx.notify();
    }

    /// Called after every painted frame with its layout and the paint time; for benchmarks and probes.
    #[doc(hidden)]
    pub fn set_paint_hook(&mut self, hook: Option<PaintHook>) {
        self.paint_hook = hook;
    }

    #[doc(hidden)]
    pub fn last_frame_timing(&self) -> FrameTiming {
        self.last_frame
    }

    fn send_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        {
            let mut term = self.session.term().lock();
            if term.grid().display_offset() != 0 {
                term.scroll_display(Scroll::Bottom);
                cx.notify();
            }
            if term.selection.take().is_some() {
                cx.notify();
            }
        }
        self.session.write(bytes);
    }

    fn handle_signals(&mut self, batch: Vec<Signal>, cx: &mut Context<Self>) {
        let mut repaint = false;
        for signal in batch {
            match signal {
                Signal::Dirty => {
                    self.session.clear_dirty();
                    repaint = true;
                }
                Signal::Exited => {
                    if !self.exited {
                        self.exited = true;
                        cx.emit(TerminalEvent::Exited);
                        repaint = true;
                    }
                }
                Signal::Term(event) => self.handle_term_event(event, cx),
            }
        }
        if repaint {
            cx.notify();
        }
    }

    fn handle_term_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Title(title) => cx.emit(TerminalEvent::Title(title)),
            Event::ResetTitle => cx.emit(TerminalEvent::Title(String::new())),
            Event::Bell => cx.emit(TerminalEvent::Bell),
            Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Event::ClipboardLoad(_, format) => {
                let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
                self.session.write(format(&text).into_bytes());
            }
            Event::ColorRequest(index, format) => {
                let rgb = self.theme.query(index, self.session.term().lock().colors());
                self.session.write(format(rgb).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => {
                let grid = self.session.size();
                let cell = self.metrics.unwrap_or(CellMetrics { width: px(8.), height: px(16.), ascent: px(12.), descent: px(4.) });
                let size = WindowSize {
                    num_lines: grid.rows,
                    num_cols: grid.cols,
                    cell_width: cell.width.as_f32() as u16,
                    cell_height: cell.height.as_f32() as u16,
                };
                self.session.write(format(size).into_bytes());
            }
            Event::CursorBlinkingChange => cx.notify(),
            Event::Exit | Event::ChildExit(_) => {
                if !self.exited {
                    self.exited = true;
                    cx.emit(TerminalEvent::Exited);
                }
            }
            Event::PtyWrite(_) | Event::Wakeup | Event::MouseCursorDirty => {}
        }
    }

    fn report_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        let mut term = self.session.term().lock();
        let changed = term.is_focused != focused;
        term.is_focused = focused;
        if changed && term.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.session.write(if focused { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() });
        }
        drop(term);
        cx.notify();
    }

    /// Called by the element when it knows its size in cells.
    pub(crate) fn request_resize(&mut self, size: GridSize, cx: &mut Context<Self>) {
        if !self.sized {
            // The first real size is applied at once, so the first frame already fits.
            self.sized = true;
            self.apply_resize(size);
            return;
        }
        if size == self.session.size() {
            self.pending_resize = None;
            self.resize_task = None;
            return;
        }
        if self.pending_resize == Some(size) {
            return;
        }
        self.pending_resize = Some(size);
        self.resize_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_DEBOUNCE).await;
            let _ = this.update(cx, |view, cx| {
                if let Some(size) = view.pending_resize.take() {
                    view.apply_resize(size);
                    cx.notify();
                }
            });
        }));
    }

    fn apply_resize(&mut self, size: GridSize) {
        let cell = self.metrics.unwrap_or(CellMetrics { width: px(8.), height: px(16.), ascent: px(12.), descent: px(4.) });
        self.session.resize(size, cell.width.as_f32().round() as u16, cell.height.as_f32().round() as u16);
    }

    // ---- keyboard ----------------------------------------------------------------------------------------------

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        let key = ks.key.as_str();
        let letter = key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic();

        if cfg!(target_os = "macos") {
            if m.platform {
                match key {
                    "c" if !m.control && !m.alt => {
                        self.copy_selection(cx);
                        cx.stop_propagation();
                    }
                    "v" if !m.control && !m.alt => {
                        self.paste_from_clipboard(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
                return;
            }
        } else {
            if m.platform {
                return;
            }
            if m.control && m.shift && !m.alt {
                match key {
                    "c" => {
                        self.copy_selection(cx);
                        cx.stop_propagation();
                        return;
                    }
                    "v" => {
                        self.paste_from_clipboard(cx);
                        cx.stop_propagation();
                        return;
                    }
                    // Every other Ctrl+Shift+letter is the host application's.
                    _ if letter => return,
                    _ => {}
                }
            }
            if cfg!(windows) && m.control && !m.shift && !m.alt {
                // Ctrl+W closes the tab (the app's binding), as Cmd+W does on macOS; shells lose it as delete-word.
                if key == "w" {
                    return;
                }
                // Windows Terminal's keys: Ctrl+C copies a selection (else interrupts), Ctrl+V pastes.
                if key == "c" && self.has_selection() {
                    self.copy_selection(cx);
                    self.clear_selection(cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "v" {
                    self.paste_from_clipboard(cx);
                    cx.stop_propagation();
                    return;
                }
            }
        }

        if is_text_key(event) {
            // Typed text arrives through the input handler (IME, dead keys, AltGr): leave the key unhandled.
            return;
        }
        let app_cursor = self.session.term().lock().mode().contains(TermMode::APP_CURSOR);
        let mods = KeyMods { ctrl: m.control, alt: m.alt, shift: m.shift };
        if let Some(bytes) = encode_key(key, ks.key_char.as_deref(), mods, app_cursor) {
            self.send_input(bytes, cx);
            cx.stop_propagation();
        }
    }

    fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste(&text, cx);
        }
    }

    fn on_modifiers_changed(&mut self, event: &ModifiersChangedEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.update_hovered_link(event.modifiers, cx);
    }

    // ---- mouse -------------------------------------------------------------------------------------------------

    pub(crate) fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(geometry) = self.geometry else {
            return;
        };
        let (row, col, side) = geometry.cell_at(event.position);
        let mods = event.modifiers;

        if event.button == MouseButton::Left
            && link_modifier(mods)
            && let Some(link) = self.link_at(row, col)
        {
            if let Some(on_open) = self.on_open.clone() {
                on_open(link.target);
            }
            return;
        }

        let mode = *self.session.term().lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !mods.shift {
            if let Some(button) = report_button(event.button) {
                self.report_mouse(button, MouseAction::Press, row, col, mods, mode);
                self.reported_button = Some(button);
                self.reported_cell = Some((row, col));
            }
            return;
        }

        if event.button == MouseButton::Left {
            let mut term = self.session.term().lock();
            let point = GridPoint::new(Line(row as i32 - term.grid().display_offset() as i32), Column(col));
            match term.selection.as_mut() {
                Some(selection) if mods.shift && event.click_count == 1 => selection.update(point, side),
                _ => {
                    let ty = match event.click_count {
                        0 | 1 => SelectionType::Simple,
                        2 => SelectionType::Semantic,
                        _ => SelectionType::Lines,
                    };
                    term.selection = Some(Selection::new(ty, point, side));
                }
            }
            self.selecting = true;
            cx.notify();
        }
    }

    pub(crate) fn mouse_move(&mut self, event: &MouseMoveEvent, hovered: bool, cx: &mut Context<Self>) {
        self.mouse_position = Some(event.position);
        let Some(geometry) = self.geometry else {
            return;
        };
        let (row, col, side) = geometry.cell_at(event.position);

        if self.selecting {
            let mut term = self.session.term().lock();
            // Dragging past the top or bottom edge scrolls.
            if event.position.y < geometry.origin.y {
                term.scroll_display(Scroll::Delta(1));
            } else if event.position.y > geometry.origin.y + geometry.cell.height * geometry.rows as f32 {
                term.scroll_display(Scroll::Delta(-1));
            }
            let point = GridPoint::new(Line(row as i32 - term.grid().display_offset() as i32), Column(col));
            if let Some(selection) = term.selection.as_mut() {
                selection.update(point, side);
            }
            drop(term);
            cx.notify();
            return;
        }

        if !hovered {
            if self.hovered_link.take().is_some() {
                cx.notify();
            }
            return;
        }

        let mode = *self.session.term().lock().mode();
        if mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG)
            && !event.modifiers.shift
            && self.reported_cell != Some((row, col))
        {
            let button = match self.reported_button {
                Some(button) => Some(button),
                None if mode.contains(TermMode::MOUSE_MOTION) => Some(MouseButtonCode::None),
                None => None,
            };
            if let Some(button) = button {
                self.report_mouse(button, MouseAction::Motion, row, col, event.modifiers, mode);
                self.reported_cell = Some((row, col));
            }
        }
        self.update_hovered_link(event.modifiers, cx);
    }

    pub(crate) fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            let mut term = self.session.term().lock();
            if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                term.selection = None;
            }
            drop(term);
            cx.notify();
        }
        if let Some(button) = self.reported_button.take()
            && let Some(geometry) = self.geometry
        {
            let (row, col, _) = geometry.cell_at(event.position);
            let mode = *self.session.term().lock().mode();
            if mode.intersects(TermMode::MOUSE_MODE) {
                self.report_mouse(button, MouseAction::Release, row, col, event.modifiers, mode);
            }
        }
    }

    pub(crate) fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(geometry) = self.geometry else {
            return;
        };
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => delta.y / geometry.cell.height,
        };
        let mode = *self.session.term().lock().mode();
        let to_program = !event.modifiers.shift
            && (mode.intersects(TermMode::MOUSE_MODE)
                || mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL));
        // Programs get one wheel event per notch (the platform reports a notch as several lines), as other
        // terminals send; local scrollback moves by lines.
        self.scroll_remainder += if to_program { lines / LINES_PER_NOTCH } else { lines };
        let whole = self.scroll_remainder.trunc();
        self.scroll_remainder -= whole;
        let n = whole as i32;
        if n == 0 {
            return;
        }
        let (row, col, _) = geometry.cell_at(event.position);
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let button = if n > 0 { MouseButtonCode::WheelUp } else { MouseButtonCode::WheelDown };
            for _ in 0..n.unsigned_abs() {
                self.report_mouse(button, MouseAction::Press, row, col, event.modifiers, mode);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !event.modifiers.shift {
            // Full-screen programs without mouse support (less, man) get arrow keys.
            let app_cursor = mode.contains(TermMode::APP_CURSOR);
            let key = if n > 0 { "up" } else { "down" };
            let mut bytes = Vec::new();
            for _ in 0..n.unsigned_abs() {
                bytes.extend(encode_key(key, None, KeyMods::NONE, app_cursor).unwrap_or_default());
            }
            self.session.write(bytes);
        } else {
            self.session.term().lock().scroll_display(Scroll::Delta(n));
            cx.notify();
        }
    }

    fn report_mouse(
        &self,
        button: MouseButtonCode,
        action: MouseAction,
        row: usize,
        col: usize,
        m: Modifiers,
        mode: TermMode,
    ) {
        let mods = KeyMods { ctrl: m.control, alt: m.alt, shift: m.shift };
        let bytes = if mode.contains(TermMode::SGR_MOUSE) {
            Some(sgr_report(button, action, col, row, mods))
        } else if action == MouseAction::Release
            && matches!(button, MouseButtonCode::WheelUp | MouseButtonCode::WheelDown)
        {
            None
        } else {
            normal_report(button, action, col, row, mods, mode.contains(TermMode::UTF8_MOUSE))
        };
        if let Some(bytes) = bytes {
            self.session.write(bytes);
        }
    }

    fn update_hovered_link(&mut self, mods: Modifiers, cx: &mut Context<Self>) {
        let link = match (link_modifier(mods), self.mouse_position, self.geometry) {
            (true, Some(position), Some(geometry)) if geometry.bounds.contains(&position) => {
                let (row, col, _) = geometry.cell_at(position);
                self.link_at(row, col)
            }
            _ => None,
        };
        if link != self.hovered_link {
            self.hovered_link = link;
            cx.notify();
        }
    }

    /// The OSC 8 hyperlink, URL or file path at viewport cell (`row`, `col`).
    pub(crate) fn link_at(&self, row: usize, col: usize) -> Option<HoveredLink> {
        let term = self.session.term().lock();
        let grid = term.grid();
        let line = Line(row as i32 - grid.display_offset() as i32);
        let cols = grid.columns();
        if col >= cols {
            return None;
        }

        if let Some(link) = grid[line][Column(col)].hyperlink() {
            let same = |c: usize| {
                grid[line][Column(c)].hyperlink().is_some_and(|h| h.id() == link.id() && h.uri() == link.uri())
            };
            let mut start = col;
            while start > 0 && same(start - 1) {
                start -= 1;
            }
            let mut end = col;
            while end + 1 < cols && same(end + 1) {
                end += 1;
            }
            return Some(HoveredLink {
                range: GridPoint::new(line, Column(start))..=GridPoint::new(line, Column(end)),
                target: link.uri().to_string(),
            });
        }

        // Plain text: the logical line (soft-wrapped rows joined), at most a few rows each way.
        let top_limit = Line(-(grid.history_size() as i32));
        let bottom_limit = Line(grid.screen_lines() as i32 - 1);
        let wraps = |l: Line| grid[l][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let mut top = line;
        while top > top_limit && line.0 - top.0 < 8 && wraps(top - 1) {
            top -= 1;
        }
        let mut bottom = line;
        while bottom < bottom_limit && bottom.0 - line.0 < 8 && wraps(bottom) {
            bottom += 1;
        }
        let mut chars = Vec::new();
        let mut points = Vec::new();
        let mut index = None;
        let mut l = top;
        while l <= bottom {
            for c in 0..cols {
                let cell = &grid[l][Column(c)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    if l == line && c == col {
                        index = Some(chars.len().saturating_sub(1));
                    }
                    continue;
                }
                if l == line && c == col {
                    index = Some(chars.len());
                }
                chars.push(if cell.c == '\0' { ' ' } else { cell.c });
                points.push(GridPoint::new(l, Column(c)));
            }
            l += 1;
        }
        let found = links::link_at(&chars, index?)?;
        let mut end = points[found.range.end - 1];
        if grid[end].flags.contains(Flags::WIDE_CHAR) {
            end.column += 1;
        }
        Some(HoveredLink { range: points[found.range.start]..=end, target: found.target })
    }

    /// The cursor's cell on screen, for the IME candidate window.
    fn cursor_bounds(&self) -> Option<Bounds<Pixels>> {
        let geometry = self.geometry?;
        let term = self.session.term().lock();
        let cursor = term.grid().cursor.point;
        let row = cursor.line.0 + term.grid().display_offset() as i32;
        if row < 0 || row as usize >= geometry.rows {
            return None;
        }
        Some(geometry.cell_bounds(row as usize, cursor.column.0, 1))
    }
}

/// Whether the key types text that should come through the input handler rather than be encoded here.
fn is_text_key(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let m = ks.modifiers;
    let Some(text) = ks.key_char.as_deref() else {
        return false;
    };
    if text.is_empty() || text.chars().any(char::is_control) {
        return false;
    }
    if matches!(ks.key.as_str(), "enter" | "tab" | "escape" | "backspace" | "delete") {
        return false;
    }
    if event.prefer_character_input {
        // AltGr characters, dead keys, layouts where the modifier produces a different character.
        return true;
    }
    if m.control || m.platform {
        return false;
    }
    if m.alt {
        // macOS Option composes characters (Option+e…); elsewhere Alt is Meta.
        return cfg!(target_os = "macos") && !text.is_ascii();
    }
    true
}

/// Ctrl+click opens links (Cmd+click on macOS).
fn link_modifier(m: Modifiers) -> bool {
    if cfg!(target_os = "macos") { m.platform } else { m.control }
}

fn report_button(button: MouseButton) -> Option<MouseButtonCode> {
    match button {
        MouseButton::Left => Some(MouseButtonCode::Left),
        MouseButton::Middle => Some(MouseButtonCode::Middle),
        MouseButton::Right => Some(MouseButtonCode::Right),
        _ => None,
    }
}

/// What pasting `text` sends: newlines as CR, wrapped in bracketed-paste markers when enabled (with any end marker
/// inside the text removed so pasted text can't end the paste early).
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let clean = normalized.replace("\x1b[201~", "").replace("\x1b[200~", "");
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        normalized.into_bytes()
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn utf16_to_byte(s: &str, utf16: usize) -> usize {
    let mut count = 0;
    for (byte, c) in s.char_indices() {
        if count >= utf16 {
            return byte;
        }
        count += c.len_utf16();
    }
    s.len()
}

impl gpui::EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let len = utf16_len(&self.marked_text);
        let range = range.start.min(len)..range.end.min(len);
        *adjusted = Some(range.clone());
        let (a, b) = (utf16_to_byte(&self.marked_text, range.start), utf16_to_byte(&self.marked_text, range.end));
        Some(self.marked_text[a..b].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let len = utf16_len(&self.marked_text);
        Some(UTF16Selection { range: self.marked_selection.clone().unwrap_or(len..len), reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked_text.is_empty()).then(|| 0..utf16_len(&self.marked_text))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked_text.clear();
        self.marked_selection = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        // Committed text (typed characters, IME results, dead-key compositions) goes to the program.
        let had_marked = !self.marked_text.is_empty();
        self.marked_text.clear();
        self.marked_selection = None;
        if !text.is_empty() {
            self.send_input(text.as_bytes().to_vec(), cx);
        }
        if had_marked {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = text.to_string();
        self.marked_selection = selected;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds()
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(utf16_len(&self.marked_text))
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("bca-terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .size_full()
            .bg(crate::element::hsla(self.theme.background))
            // Files dropped from Explorer or Finder: their paths are typed in, as a terminal does.
            .on_drop(cx.listener(|view: &mut Self, paths: &gpui::ExternalPaths, window, cx| {
                window.focus(&view.focus, cx);
                view.paste(&dropped_paths(paths.paths(), cfg!(windows)), cx);
            }))
            .child(TerminalElement::new(cx.entity()))
    }
}

/// What dropping `paths` types: each path, quoted the way the shell reads it, followed by a space. On Windows a path
/// with a space or a character PowerShell gives meaning goes in double quotes (a path cannot contain `"`); elsewhere
/// such characters get a backslash, as Terminal.app does.
pub fn dropped_paths(paths: &[std::path::PathBuf], windows: bool) -> String {
    let mut out = String::new();
    for path in paths {
        let path = path.to_string_lossy();
        if windows {
            let plain = path.chars().all(|c| c.is_alphanumeric() || r"\/:._-+~".contains(c));
            if plain { out.push_str(&path) } else { out.push_str(&format!("\"{path}\"")) }
        } else {
            for c in path.chars() {
                if !(c.is_alphanumeric() || "/._-+,@%:=".contains(c)) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_files_type_their_paths_quoted_for_the_shell() {
        use std::path::PathBuf;
        let win = [PathBuf::from(r"C:\Users\me\shot.png"), PathBuf::from(r"C:\Users\me\My Docs\a (1).txt")];
        assert_eq!(dropped_paths(&win, true), r#"C:\Users\me\shot.png "C:\Users\me\My Docs\a (1).txt" "#);
        let unix = [PathBuf::from("/Users/me/My Docs/a (1).txt")];
        assert_eq!(dropped_paths(&unix, false), r"/Users/me/My\ Docs/a\ \(1\).txt ");
        assert_eq!(dropped_paths(&[], true), "");
    }

    #[test]
    fn paste_normalizes_newlines_and_brackets() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(paste_bytes("x", true), b"\x1b[200~x\x1b[201~");
        assert_eq!(paste_bytes("evil\x1b[201~rm -rf", true), b"\x1b[200~evilrm -rf\x1b[201~");
    }

    #[test]
    fn utf16_offsets() {
        let s = "a😀中";
        assert_eq!(utf16_len(s), 4);
        assert_eq!(utf16_to_byte(s, 0), 0);
        assert_eq!(utf16_to_byte(s, 1), 1);
        assert_eq!(utf16_to_byte(s, 3), 5);
        assert_eq!(utf16_to_byte(s, 4), 8);
        assert_eq!(utf16_to_byte(s, 9), 8);
    }

    #[test]
    fn cell_hit_testing() {
        let g = Geometry {
            origin: point(px(10.), px(20.)),
            cell: CellMetrics { width: px(8.), height: px(16.), ascent: px(12.), descent: px(4.) },
            rows: 10,
            cols: 40,
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(340.), px(200.))),
        };
        assert_eq!(g.cell_at(point(px(10.), px(20.))), (0, 0, Side::Left));
        assert_eq!(g.cell_at(point(px(15.), px(20.))), (0, 0, Side::Right));
        assert_eq!(g.cell_at(point(px(10. + 8. * 3. + 1.), px(20. + 16. * 2. + 3.))), (2, 3, Side::Left));
        assert_eq!(g.cell_at(point(px(0.), px(0.))), (0, 0, Side::Left));
        assert_eq!(g.cell_at(point(px(1000.), px(1000.))), (9, 39, Side::Right));
        assert_eq!(g.cell_bounds(1, 2, 2), Bounds::new(point(px(26.), px(36.)), size(px(16.), px(16.))));
    }
}
