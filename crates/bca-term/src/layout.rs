//! Turning the visible grid into paint instructions: background rectangles, styled text chunks placed on cell
//! columns, and the cursor. Pure (no gpui), so the cell math is unit-tested.
//!
//! A chunk holds only narrow characters of one style, so glyph `i` of a chunk sits in column `col + i` (the element
//! shapes it with a forced cell advance). Every wide character (CJK, emoji) is a chunk of its own spanning two cells:
//! its position never depends on how the font measured what came before it.

use crate::theme::{TermTheme, dim};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{CursorShape, NamedColor, Rgb};
use std::ops::RangeInclusive;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlineKind {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// How a run of text looks (backgrounds are painted separately).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkStyle {
    pub fg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: Option<UnderlineKind>,
    pub underline_color: Option<Rgb>,
    pub strikethrough: bool,
}

impl ChunkStyle {
    fn decorated(&self) -> bool {
        self.underline.is_some() || self.strikethrough
    }
}

/// Text starting at cell (`row`, `col`) and covering `cells` columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextChunk {
    pub row: usize,
    pub col: usize,
    pub cells: usize,
    pub text: String,
    pub style: ChunkStyle,
    /// One wide character (2 cells); otherwise one cell per character.
    pub wide: bool,
}

/// A run of cells on one row whose background differs from the theme's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgRect {
    pub row: usize,
    pub col: usize,
    pub cols: usize,
    pub color: Rgb,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorLayout {
    pub row: usize,
    pub col: usize,
    /// 2 on a wide character.
    pub cells: usize,
    pub shape: CursorShape,
    pub color: Rgb,
    /// The character under the cursor, redrawn in `text_color` over a block cursor.
    pub text: String,
    pub text_color: Rgb,
    pub bold: bool,
    pub italic: bool,
}

/// Everything the element paints for one frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameLayout {
    pub rows: usize,
    pub cols: usize,
    pub display_offset: usize,
    pub backgrounds: Vec<BgRect>,
    pub chunks: Vec<TextChunk>,
    pub cursor: Option<CursorLayout>,
}

impl FrameLayout {
    /// The text of viewport row `row` as painted (wide characters once, blanks as spaces), for tests and probes.
    pub fn row_text(&self, row: usize) -> String {
        let mut out: Vec<char> = Vec::new();
        for chunk in self.chunks.iter().filter(|c| c.row == row) {
            while out.len() < chunk.col {
                out.push(' ');
            }
            out.extend(chunk.text.chars());
            if chunk.wide {
                // Keep `out.len()` in column units.
                out.push('\u{0}');
            }
        }
        out.into_iter().filter(|&c| c != '\u{0}').collect::<String>().trim_end().to_string()
    }
}

fn underline_kind(flags: Flags) -> Option<UnderlineKind> {
    if flags.contains(Flags::UNDERCURL) {
        Some(UnderlineKind::Curly)
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Some(UnderlineKind::Double)
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Some(UnderlineKind::Dotted)
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Some(UnderlineKind::Dashed)
    } else if flags.contains(Flags::UNDERLINE) {
        Some(UnderlineKind::Single)
    } else {
        None
    }
}

struct RowBuilder<'a> {
    row: usize,
    chunks: &'a mut Vec<TextChunk>,
    backgrounds: &'a mut Vec<BgRect>,
    current: Option<TextChunk>,
}

impl RowBuilder<'_> {
    fn flush(&mut self) {
        if let Some(mut chunk) = self.current.take() {
            // Blanks only extend a chunk; trailing ones paint nothing.
            let trimmed = chunk.text.trim_end_matches(' ').len();
            chunk.cells -= chunk.text.len() - trimmed;
            chunk.text.truncate(trimmed);
            if !chunk.text.is_empty() {
                self.chunks.push(chunk);
            }
        }
    }

    fn background(&mut self, col: usize, cols: usize, color: Rgb) {
        if let Some(last) = self.backgrounds.last_mut()
            && last.row == self.row
            && last.col + last.cols == col
            && last.color == color
        {
            last.cols += cols;
            return;
        }
        self.backgrounds.push(BgRect { row: self.row, col, cols, color });
    }
}

/// Lays out the visible part of `term` (honouring its scrollback offset and selection). `link` is the grid range of
/// the hovered link, drawn underlined.
pub fn layout_frame<T: EventListener>(
    term: &Term<T>,
    theme: &TermTheme,
    link: Option<&RangeInclusive<Point>>,
) -> FrameLayout {
    let content = term.renderable_content();
    let colors = content.colors;
    let selection = content.selection;
    let display_offset = content.display_offset;
    let cursor = content.cursor;
    let rows = term.screen_lines();
    let cols = term.columns();
    let grid = term.grid();
    let link_color = theme.link;

    let mut frame = FrameLayout { rows, cols, display_offset, ..Default::default() };
    let mut cursor_style: Option<(String, ChunkStyle, Rgb, bool)> = None;
    let cursor_row = cursor.point.line.0 + display_offset as i32;

    for row in 0..rows {
        let line = Line(row as i32 - display_offset as i32);
        let mut b = RowBuilder { row, chunks: &mut frame.chunks, backgrounds: &mut frame.backgrounds, current: None };
        for col in 0..cols {
            let point = Point::new(line, Column(col));
            let cell: &Cell = &grid[point];
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                // The wide character before it painted both cells.
                continue;
            }
            let wide = flags.contains(Flags::WIDE_CHAR);
            let width = if wide { 2 } else { 1 };

            let mut fg = theme.resolve(cell.fg, colors);
            let mut bg = theme.resolve(cell.bg, colors);
            if flags.contains(Flags::DIM) {
                fg = dim(fg, theme.background);
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if selection.is_some_and(|s| s.contains(point)) {
                bg = theme.selection;
                if let Some(sel_fg) = theme.selection_foreground {
                    fg = sel_fg;
                }
            }
            if bg != theme.background {
                b.background(col, width, bg);
            }

            let hovered = link.is_some_and(|r| r.contains(&point));
            let mut underline = underline_kind(flags);
            let mut underline_color = cell.underline_color().map(|c| theme.resolve(c, colors));
            if hovered {
                underline = Some(UnderlineKind::Single);
                underline_color = link_color.or(underline_color);
            }
            let style = ChunkStyle {
                fg,
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underline,
                underline_color,
                strikethrough: flags.contains(Flags::STRIKEOUT),
            };

            let hidden = flags.contains(Flags::HIDDEN);
            let c = if cell.c == '\0' || flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) { ' ' } else { cell.c };
            let mut text = String::new();
            if !hidden {
                text.push(c);
                if let Some(zw) = cell.zerowidth() {
                    text.extend(zw.iter());
                }
            }
            if row as i32 == cursor_row && col == cursor.point.column.0 {
                cursor_style = Some((text.clone(), style.clone(), bg, wide));
            }

            let blank = text.is_empty() || text == " ";
            if blank {
                // Blanks paint nothing; they extend an undecorated chunk so words stay in one shaped run.
                if style.decorated() {
                    b.flush();
                    b.current = Some(TextChunk { row, col, cells: width, text: " ".into(), style, wide: false });
                    b.flush_decorated_blank();
                } else if b.current.as_ref().is_some_and(|c| !c.style.decorated() && !c.wide) {
                    let cur = b.current.as_mut().unwrap();
                    cur.text.push(' ');
                    cur.cells += 1;
                } else {
                    b.flush();
                }
                continue;
            }
            if wide {
                b.flush();
                b.chunks.push(TextChunk { row, col, cells: 2, text, style, wide: true });
                continue;
            }
            match b.current.as_mut() {
                Some(cur) if cur.style == style => {
                    cur.text.push_str(&text);
                    cur.cells += 1;
                }
                _ => {
                    b.flush();
                    b.current = Some(TextChunk { row, col, cells: 1, text, style, wide: false });
                }
            }
        }
        b.flush();
    }

    if cursor.shape != CursorShape::Hidden
        && cursor_row >= 0
        && (cursor_row as usize) < rows
        && let Some((text, style, bg, wide)) = cursor_style
    {
        let color = colors[NamedColor::Cursor].unwrap_or(theme.cursor);
        frame.cursor = Some(CursorLayout {
            row: cursor_row as usize,
            col: cursor.point.column.0,
            cells: if wide { 2 } else { 1 },
            shape: cursor.shape,
            color,
            text: text.trim().to_string(),
            // Text under a block cursor takes the cell's background; if that would vanish, the theme's.
            text_color: if bg == color { theme.background } else { bg },
            bold: style.bold,
            italic: style.italic,
        });
    }
    frame
}

impl RowBuilder<'_> {
    /// An underlined/struck blank is its own one-cell chunk (the decoration is what paints).
    fn flush_decorated_blank(&mut self) {
        if let Some(chunk) = self.current.take() {
            self.chunks.push(chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GridSize;
    use crate::theme::rgb_hex;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: u16, rows: u16, input: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &GridSize { cols, rows }, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, input.as_bytes());
        t
    }

    fn frame(input: &str) -> FrameLayout {
        layout_frame(&term(20, 4, input), &TermTheme::default(), None)
    }

    fn chunks(f: &FrameLayout, row: usize) -> Vec<(usize, usize, &str)> {
        f.chunks.iter().filter(|c| c.row == row).map(|c| (c.col, c.cells, c.text.as_str())).collect()
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let f = frame("a中b😀c");
        assert_eq!(chunks(&f, 0), vec![(0, 1, "a"), (1, 2, "中"), (3, 1, "b"), (4, 2, "😀"), (6, 1, "c")]);
        assert!(f.chunks[1].wide && f.chunks[3].wide && !f.chunks[0].wide);
        assert_eq!(f.row_text(0), "a中b😀c");
        let cursor = f.cursor.unwrap();
        assert_eq!((cursor.row, cursor.col), (0, 7));
    }

    #[test]
    fn cursor_on_a_wide_character_covers_both_cells() {
        let f = frame("x日本\x1b[2G");
        let cursor = f.cursor.unwrap();
        assert_eq!((cursor.col, cursor.cells, cursor.text.as_str()), (1, 2, "日"));
    }

    #[test]
    fn words_share_a_chunk_and_trailing_blanks_are_dropped() {
        let f = frame("hello world   \r\n  indented");
        assert_eq!(chunks(&f, 0), vec![(0, 11, "hello world")]);
        assert_eq!(chunks(&f, 1), vec![(2, 8, "indented")]);
    }

    #[test]
    fn colours_split_chunks_and_paint_backgrounds() {
        let theme = TermTheme::default();
        let f = frame("a\x1b[31mred\x1b[0m \x1b[41m  \x1b[0mz");
        assert_eq!(chunks(&f, 0), vec![(0, 1, "a"), (1, 3, "red"), (7, 1, "z")]);
        assert_eq!(f.chunks[1].style.fg, theme.ansi[1]);
        assert_eq!(f.chunks[0].style.fg, theme.foreground);
        assert_eq!(f.backgrounds, vec![BgRect { row: 0, col: 5, cols: 2, color: theme.ansi[1] }]);
    }

    #[test]
    fn truecolor_and_256_colours() {
        let f = frame("\x1b[38;2;1;2;3mT\x1b[38;5;196mR");
        assert_eq!(f.chunks[0].style.fg, Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(f.chunks[1].style.fg, rgb_hex(0xff0000));
    }

    #[test]
    fn wide_background_covers_two_cells() {
        let theme = TermTheme::default();
        let f = frame("\x1b[44m中\x1b[0m");
        assert_eq!(f.backgrounds, vec![BgRect { row: 0, col: 0, cols: 2, color: theme.ansi[4] }]);
    }

    #[test]
    fn text_attributes() {
        let f = frame(
            "\x1b[1mB\x1b[0m\x1b[3mI\x1b[0m\x1b[4mU\x1b[0m\x1b[9mS\x1b[0m\x1b[4:3mC\x1b[0m\x1b[8mH\x1b[0m\x1b[2mD",
        );
        let theme = TermTheme::default();
        let by_text = |t: &str| f.chunks.iter().find(|c| c.text == t).unwrap().style.clone();
        assert!(by_text("B").bold);
        assert!(by_text("I").italic);
        assert_eq!(by_text("U").underline, Some(UnderlineKind::Single));
        assert!(by_text("S").strikethrough);
        assert_eq!(by_text("C").underline, Some(UnderlineKind::Curly));
        assert!(f.chunks.iter().all(|c| c.text != "H"), "hidden text is not painted");
        assert_eq!(by_text("D").fg, dim(theme.foreground, theme.background));
        assert_eq!(f.row_text(0), "BIUSC D");
    }

    #[test]
    fn inverse_swaps_colours() {
        let theme = TermTheme::default();
        let f = frame("\x1b[7mX");
        assert_eq!(f.chunks[0].style.fg, theme.background);
        assert_eq!(f.backgrounds, vec![BgRect { row: 0, col: 0, cols: 1, color: theme.foreground }]);
    }

    #[test]
    fn selection_is_highlighted() {
        let theme = TermTheme::default();
        let mut t = term(20, 4, "select me");
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(2)),
            alacritty_terminal::index::Side::Left,
        );
        sel.update(Point::new(Line(0), Column(4)), alacritty_terminal::index::Side::Right);
        t.selection = Some(sel);
        let f = layout_frame(&t, &theme, None);
        assert_eq!(f.backgrounds, vec![BgRect { row: 0, col: 2, cols: 3, color: theme.selection }]);
    }

    #[test]
    fn hovered_link_is_underlined() {
        let t = term(20, 4, "go http://x.y now");
        let range = Point::new(Line(0), Column(3))..=Point::new(Line(0), Column(12));
        let f = layout_frame(&t, &TermTheme::default(), Some(&range));
        let link = f.chunks.iter().find(|c| c.text == "http://x.y").unwrap();
        assert_eq!(link.style.underline, Some(UnderlineKind::Single));
        assert_eq!(chunks(&f, 0), vec![(0, 2, "go"), (3, 10, "http://x.y"), (14, 3, "now")]);
    }

    #[test]
    fn scrollback_offset_and_hidden_cursor() {
        let mut t = term(10, 2, "one\r\ntwo\r\nthree\x1b[?25l");
        let f = layout_frame(&t, &TermTheme::default(), None);
        assert_eq!((f.row_text(0), f.row_text(1)), ("two".into(), "three".into()));
        assert!(f.cursor.is_none());
        t.scroll_display(alacritty_terminal::grid::Scroll::Delta(1));
        let f = layout_frame(&t, &TermTheme::default(), None);
        assert_eq!((f.row_text(0), f.row_text(1), f.display_offset), ("one".into(), "two".into(), 1));
    }

    #[test]
    fn cursor_shapes_follow_decscusr() {
        assert_eq!(frame("\x1b[6 q").cursor.unwrap().shape, CursorShape::Beam);
        assert_eq!(frame("\x1b[4 q").cursor.unwrap().shape, CursorShape::Underline);
        assert_eq!(frame("\x1b[2 q").cursor.unwrap().shape, CursorShape::Block);
    }

    #[test]
    fn full_screen_layout_is_fast() {
        // 200×60 of styled text: the pure layout part of a frame must be a small fraction of 16 ms.
        let mut s = String::new();
        for row in 0..60 {
            for col in 0..200 {
                s.push_str(&format!("\x1b[38;5;{}m{}", (row * 7 + col) % 256, (b'a' + (col % 26) as u8) as char));
            }
        }
        let t = term(200, 60, &s);
        let theme = TermTheme::default();
        let start = std::time::Instant::now();
        let n = 20;
        for _ in 0..n {
            std::hint::black_box(layout_frame(&t, &theme, None));
        }
        let per = start.elapsed() / n;
        assert!(per.as_millis() < 8, "layout took {per:?}");
    }
}
