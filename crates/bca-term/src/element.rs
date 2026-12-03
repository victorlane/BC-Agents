//! The gpui element that paints a terminal: cell backgrounds as quads, text as shaped runs placed on cell columns,
//! the cursor, IME composition, and the mouse wiring. It sizes the grid from its own bounds (not the window), so it
//! works inside split panes.

use crate::layout::{FrameLayout, TextChunk, UnderlineKind, layout_frame};
use crate::session::GridSize;
use crate::view::{CellMetrics, Geometry, TerminalView};
use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use gpui::{
    App, BorderStyle, Bounds, ContentMask, CursorStyle, DecorationRun, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, Font, FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, LineLayout, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent,
    ShapedLine, StrikethroughStyle, Style, TextAlign, TextRun, UnderlineStyle, Window, fill, outline, point, px,
    relative, size,
};
use std::sync::Arc;
use std::time::Instant;

pub(crate) fn hsla(c: Rgb) -> Hsla {
    gpui::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

pub struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    pub fn new(view: Entity<TerminalView>) -> Self {
        TerminalElement { view }
    }
}

pub struct PrepaintState {
    frame: FrameLayout,
    geometry: Geometry,
    background: Hsla,
    lines: Vec<PaintLine>,
    cursor_text: Option<(Point<Pixels>, ShapedLine)>,
    marked: Option<(Point<Pixels>, ShapedLine)>,
    focused: bool,
    link_hovered: bool,
    hitbox: Hitbox,
    started: Instant,
}

fn styled_font(base: &Font, bold: bool, italic: bool) -> Font {
    let mut font = base.clone();
    if bold {
        font.weight = FontWeight::BOLD;
    }
    if italic {
        font.style = FontStyle::Italic;
    }
    font
}

/// Cell width from the font's advance of 'M'; line height from the size unless set.
pub(crate) fn measure(font: &Font, font_size: Pixels, line_height: Option<Pixels>, window: &Window) -> CellMetrics {
    let ts = window.text_system();
    let id = ts.resolve_font(font);
    let width = ts.advance(id, font_size, 'M').map(|s| s.width).unwrap_or(font_size * 0.6);
    let height = line_height.unwrap_or_else(|| (font_size * 1.35).round());
    // Read from a laid-out line, so the values are in the terms the painter uses.
    let run = TextRun { len: 1, font: font.clone(), color: hsla(Rgb { r: 0, g: 0, b: 0 }), background_color: None, underline: None, strikethrough: None };
    let sample = ts.layout_line("M", font_size, &[run], None);
    CellMetrics { width, height, ascent: sample.ascent, descent: sample.descent }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> PrepaintState {
        let started = Instant::now();
        let (font, font_size, line_height, padding, metrics) = {
            let v = self.view.read(cx);
            (v.font.clone(), v.font_size, v.line_height, v.padding, v.metrics)
        };
        let cell = metrics.unwrap_or_else(|| measure(&font, font_size, line_height, window));
        let cols = ((bounds.size.width - padding * 2.) / cell.width).floor().max(2.) as u16;
        let rows = ((bounds.size.height - padding * 2.) / cell.height).floor().max(1.) as u16;
        self.view.update(cx, |view, cx| {
            view.metrics = Some(cell);
            view.request_resize(GridSize { cols, rows }, cx);
        });

        let view = self.view.read(cx);
        let theme = view.theme.clone();
        // Focused within an inactive window still draws the unfocused (hollow) cursor.
        let focused = view.focus.is_focused(window) && window.is_window_active();
        let marked_text = view.marked_text.clone();
        let link_hovered = view.hovered_link.is_some();
        let layout_start = Instant::now();
        let frame = {
            let term = view.session.term().lock();
            layout_frame(&term, &theme, view.hovered_link.as_ref().map(|l| &l.range))
        };
        let layout_time = layout_start.elapsed();

        // Whole pixels: a fractional origin (a pane at y = 44.5) blurs every glyph and moves it by a pixel between frames.
        let origin = bounds.origin + point(padding, padding);
        let origin = point(origin.x.round(), origin.y.round());
        let geometry = Geometry { origin, cell, rows: frame.rows, cols: frame.cols, bounds };
        let shape_start = Instant::now();
        let text_system = window.text_system().clone();
        let fonts = [
            styled_font(&font, false, false),
            styled_font(&font, true, false),
            styled_font(&font, false, true),
            styled_font(&font, true, true),
        ];
        let mut lines = Vec::with_capacity(frame.rows * 2);
        for piece in merge_chunks(&frame, &fonts) {
            // Narrow text advances exactly one cell per character; a wide character is centred on its two cells.
            let force = (!piece.wide).then_some(cell.width);
            let layout = pin_baseline(text_system.layout_line(piece.text.as_str(), font_size, &piece.runs, force), cell);
            let mut at = geometry.cell_bounds(piece.row, piece.col, 1).origin;
            if piece.wide {
                let slack = cell.width * 2. - layout.width;
                if slack > px(0.) {
                    at.x += slack / 2.;
                }
            }
            lines.push(PaintLine { origin: at, layout, decorations: piece.decorations });
        }

        let cursor_text =
            frame.cursor.as_ref().filter(|c| focused && c.shape == CursorShape::Block && !c.text.is_empty()).map(|c| {
                let run = TextRun {
                    len: c.text.len(),
                    font: styled_font(&font, c.bold, c.italic),
                    color: hsla(c.text_color),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = text_system.shape_line(c.text.clone().into(), font_size, &[run], None);
                let mut at = geometry.cell_bounds(c.row, c.col, c.cells).origin;
                let slack = cell.width * c.cells as f32 - shaped.width;
                if c.cells == 2 && slack > px(0.) {
                    at.x += slack / 2.;
                }
                (at, shaped)
            });

        let marked = (!marked_text.is_empty()).then(|| {
            let fg = hsla(theme.foreground);
            let run = TextRun {
                len: marked_text.len(),
                font: font.clone(),
                color: fg,
                background_color: None,
                underline: Some(UnderlineStyle { thickness: px(1.), color: Some(fg), wavy: false }),
                strikethrough: None,
            };
            let shaped = text_system.shape_line(marked_text.into(), font_size, &[run], None);
            let (row, col) = frame.cursor.as_ref().map(|c| (c.row, c.col)).unwrap_or_else(|| {
                let term = view.session.term().lock();
                let p = term.grid().cursor.point;
                ((p.line.0.max(0) as usize).min(frame.rows.saturating_sub(1)), p.column.0)
            });
            (geometry.cell_bounds(row, col, 1).origin, shaped)
        });
        let shape_time = shape_start.elapsed();

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.view.update(cx, |view, _| {
            view.geometry = Some(geometry);
            view.last_frame.layout = layout_time;
            view.last_frame.shape = shape_time;
        });
        PrepaintState {
            frame,
            geometry,
            background: hsla(theme.background),
            lines,
            cursor_text,
            marked,
            focused,
            link_hovered,
            hitbox,
            started,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        state: &mut PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let paint_start = Instant::now();
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.view.clone()), cx);
        self.register_mouse(&state.hitbox, window);
        window.set_cursor_style(
            if state.link_hovered { CursorStyle::PointingHand } else { CursorStyle::IBeam },
            &state.hitbox,
        );

        let geometry = state.geometry;
        let cell = geometry.cell;
        let line_height = cell.height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, state.background));
            for bg in &state.frame.backgrounds {
                window.paint_quad(fill(geometry.cell_bounds(bg.row, bg.col, bg.cols), hsla(bg.color)));
            }
            for line in &state.lines {
                let _ =
                    line.layout.paint(line.origin, line_height, TextAlign::Left, None, &line.decorations, window, cx);
            }

            if let Some(cursor) = &state.frame.cursor {
                let cb = geometry.cell_bounds(cursor.row, cursor.col, cursor.cells);
                let color = hsla(cursor.color);
                let bar = px(2.).max((cell.width * 0.12).round());
                match cursor.shape {
                    CursorShape::Hidden => {}
                    // Unfocused, any cursor shows as a hollow block.
                    _ if !state.focused => window.paint_quad(outline(cb, color, BorderStyle::Solid)),
                    CursorShape::HollowBlock => window.paint_quad(outline(cb, color, BorderStyle::Solid)),
                    CursorShape::Block => {
                        window.paint_quad(fill(cb, color));
                        if let Some((at, line)) = &state.cursor_text {
                            let _ = line.paint(*at, line_height, TextAlign::Left, None, window, cx);
                        }
                    }
                    CursorShape::Beam => {
                        window.paint_quad(fill(Bounds::new(cb.origin, size(bar, cb.size.height)), color))
                    }
                    CursorShape::Underline => window.paint_quad(fill(
                        Bounds::new(point(cb.origin.x, cb.origin.y + cb.size.height - bar), size(cb.size.width, bar)),
                        color,
                    )),
                }
            }

            if let Some((at, line)) = &state.marked {
                // Composition covers the cells it overlaps.
                let width = line.width.max(cell.width);
                window.paint_quad(fill(Bounds::new(*at, size(width, line_height)), state.background));
                let _ = line.paint(*at, line_height, TextAlign::Left, None, window, cx);
                if state.focused {
                    window.paint_quad(fill(
                        Bounds::new(point(at.x + line.width, at.y), size(px(2.), line_height)),
                        hsla(state.frame.cursor.as_ref().map(|c| c.color).unwrap_or(Rgb { r: 255, g: 255, b: 255 })),
                    ));
                }
            }
        });

        let painted_at = Instant::now();
        let frame = std::mem::take(&mut state.frame);
        let started = state.started;
        self.view.update(cx, |view, _| {
            view.last_frame.paint = paint_start.elapsed();
            let _ = started;
            if let Some(hook) = view.paint_hook.as_mut() {
                hook(&frame, painted_at);
            }
        });
    }
}

/// A shaped line ready to paint, with its colours and decorations kept apart from shaping.
pub struct PaintLine {
    origin: Point<Pixels>,
    layout: Arc<LineLayout>,
    decorations: Vec<DecorationRun>,
}

/// `layout` with the main font's ascent and descent: gpui centres a line on the tallest font in it, so a piece with a
/// fallback glyph would otherwise sit a pixel or two higher or lower than the text beside it.
fn pin_baseline(layout: Arc<LineLayout>, cell: CellMetrics) -> Arc<LineLayout> {
    if layout.ascent == cell.ascent && layout.descent == cell.descent {
        return layout;
    }
    Arc::new(LineLayout {
        font_size: layout.font_size,
        width: layout.width,
        ascent: cell.ascent,
        descent: cell.descent,
        runs: layout.runs.clone(),
        len: layout.len,
    })
}

/// One line to shape: consecutive narrow chunks of a row joined (gaps filled with blanks), or one wide character.
struct Piece {
    row: usize,
    col: usize,
    cells: usize,
    wide: bool,
    text: String,
    /// Shaping runs: font changes only. Colour doesn't change glyphs, and splitting shaping on every colour change
    /// would cost a font run per cell on a screen of per-cell colours.
    runs: Vec<TextRun>,
    /// Paint runs: colour, underline, strikethrough.
    decorations: Vec<DecorationRun>,
}

impl Piece {
    fn push(&mut self, len: usize, font: &Font, decoration: DecorationRun) {
        match self.runs.last_mut() {
            Some(last) if last.font == *font => last.len += len,
            _ => self.runs.push(TextRun {
                len,
                font: font.clone(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }),
        }
        match self.decorations.last_mut() {
            Some(last)
                if last.color == decoration.color
                    && last.underline == decoration.underline
                    && last.strikethrough == decoration.strikethrough =>
            {
                last.len += decoration.len
            }
            _ => self.decorations.push(decoration),
        }
    }
}

fn chunk_decoration(chunk: &TextChunk) -> DecorationRun {
    let fg = hsla(chunk.style.fg);
    DecorationRun {
        len: chunk.text.len() as u32,
        color: fg,
        background_color: None,
        underline: chunk.style.underline.map(|kind| UnderlineStyle {
            thickness: if kind == UnderlineKind::Double { px(2.) } else { px(1.) },
            color: Some(chunk.style.underline_color.map(hsla).unwrap_or(fg)),
            wavy: kind == UnderlineKind::Curly,
        }),
        strikethrough: chunk.style.strikethrough.then_some(StrikethroughStyle { thickness: px(1.), color: Some(fg) }),
    }
}

/// Joins a row's narrow chunks into one line to shape (shaping and its cache work per line, so a screen of per-cell
/// colours costs ~rows lines instead of ~cells).
fn merge_chunks(frame: &FrameLayout, fonts: &[Font; 4]) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::with_capacity(frame.rows * 2);
    for chunk in &frame.chunks {
        let font = &fonts[chunk.style.bold as usize + 2 * chunk.style.italic as usize];
        let decoration = chunk_decoration(chunk);
        if !chunk.wide
            && let Some(p) = pieces.last_mut()
            && !p.wide
            && p.row == chunk.row
            && chunk.col >= p.col + p.cells
        {
            let gap = chunk.col - (p.col + p.cells);
            if gap > 0 {
                p.text.extend(std::iter::repeat_n(' ', gap));
                let blank =
                    DecorationRun { len: gap as u32, underline: None, strikethrough: None, ..decoration.clone() };
                p.push(gap, font, blank);
            }
            p.text.push_str(&chunk.text);
            p.push(chunk.text.len(), font, decoration);
            p.cells = chunk.col + chunk.cells - p.col;
            continue;
        }
        let mut piece = Piece {
            row: chunk.row,
            col: chunk.col,
            cells: chunk.cells,
            wide: chunk.wide,
            text: chunk.text.clone(),
            runs: Vec::new(),
            decorations: Vec::new(),
        };
        piece.push(chunk.text.len(), font, decoration);
        pieces.push(piece);
    }
    pieces
}

impl TerminalElement {
    fn register_mouse(&self, hitbox: &Hitbox, window: &mut Window) {
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.is_hovered(window) {
                view.update(cx, |view, cx| view.mouse_down(event, window, cx));
            }
        });
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                let hovered = hb.is_hovered(window);
                view.update(cx, |view, cx| view.mouse_move(event, hovered, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.mouse_up(event, cx));
            }
        });
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.is_hovered(window) {
                view.update(cx, |view, cx| view.scroll(event, cx));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GridSize;
    use crate::theme::TermTheme;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    fn shaping_runs(input: &str) -> Vec<Vec<usize>> {
        let mut t = Term::new(Config::default(), &GridSize { cols: 30, rows: 3 }, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, input.as_bytes());
        let frame = layout_frame(&t, &TermTheme::default(), None);
        let f = gpui::font("Mono");
        let fonts =
            [f.clone(), styled_font(&f, true, false), styled_font(&f, false, true), styled_font(&f, true, true)];
        merge_chunks(&frame, &fonts).into_iter().map(|p| p.runs.iter().map(|r| r.len).collect()).collect()
    }

    #[test]
    fn shaping_runs_split_on_font_only() {
        assert_eq!(shaping_runs("\x1b[31ma\x1b[32mb\x1b[0m  \x1b[1mc\x1b[0md"), vec![vec![2, 3, 1]]);
    }

    fn pieces(input: &str) -> Vec<(usize, usize, bool, String, Vec<usize>)> {
        let mut t = Term::new(Config::default(), &GridSize { cols: 30, rows: 3 }, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, input.as_bytes());
        let frame = layout_frame(&t, &TermTheme::default(), None);
        let f = gpui::font("Mono");
        let fonts = [f.clone(), f.clone(), f.clone(), f];
        merge_chunks(&frame, &fonts)
            .into_iter()
            .map(|p| (p.row, p.col, p.wide, p.text, p.decorations.iter().map(|r| r.len as usize).collect()))
            .collect()
    }

    #[test]
    fn colours_share_a_shaped_line_and_wide_characters_stand_alone() {
        assert_eq!(
            pieces("\x1b[31ma\x1b[32mb\x1b[0m  \x1b[1mc\x1b[0m中d"),
            vec![
                (0, 0, false, "ab  c".to_string(), vec![1, 1, 3]),
                (0, 5, true, "中".to_string(), vec![3]),
                (0, 7, false, "d".to_string(), vec![1]),
            ]
        );
    }

    #[test]
    fn rows_are_separate_lines() {
        let p = pieces("one\r\ntwo");
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].0, p[1].0), (0, 1));
    }
}
