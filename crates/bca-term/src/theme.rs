//! Terminal colours: the host's theme, the xterm 256-colour palette, and colour resolution for cells.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// `0xRRGGBB` → [`Rgb`].
pub const fn rgb_hex(hex: u32) -> Rgb {
    Rgb { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8 }
}

/// The 16 named colours of the default theme (a dark-terminal set).
pub const DEFAULT_ANSI: [u32; 16] = [
    0x1d1f21, 0xe5645f, 0x4fb477, 0xe0a84a, 0x5b9cf5, 0xc678dd, 0x56b6c2, 0xc5c8c6, //
    0x5f636c, 0xff7b72, 0x7ee2a0, 0xf0c25a, 0x8ab8ff, 0xd8a2f0, 0x80d4dc, 0xffffff,
];

/// Colours the view paints with. The host sets it with `TerminalView::set_theme`; programs may still override single
/// colours with OSC 4/10/11/12, which win over the theme until they reset them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermTheme {
    /// Default background (SGR 49) and the view's own background.
    pub background: Rgb,
    /// Default foreground (SGR 39).
    pub foreground: Rgb,
    /// Cursor colour; the character under a block cursor is drawn in `background`.
    pub cursor: Rgb,
    /// Background of selected cells.
    pub selection: Rgb,
    /// Foreground of selected cells; `None` keeps each cell's own colour.
    pub selection_foreground: Option<Rgb>,
    /// Colour of a link underlined under the mouse (Ctrl/Cmd held); `None` uses the cell's foreground.
    pub link: Option<Rgb>,
    /// The 16 named colours: black, red, green, yellow, blue, magenta, cyan, white, then their bright variants.
    pub ansi: [Rgb; 16],
}

impl Default for TermTheme {
    fn default() -> Self {
        let mut ansi = [Rgb::default(); 16];
        for (slot, hex) in ansi.iter_mut().zip(DEFAULT_ANSI) {
            *slot = rgb_hex(hex);
        }
        TermTheme {
            background: rgb_hex(0x0e1511),
            foreground: rgb_hex(0xe9efe9),
            cursor: rgb_hex(0xe9efe9),
            selection: rgb_hex(0x2f5a44),
            selection_foreground: None,
            link: None,
            ansi,
        }
    }
}

impl TermTheme {
    /// Palette entry `i` of the 256 colours: the theme's 16, the 6×6×6 cube, 24 greys.
    pub fn palette(&self, i: u8) -> Rgb {
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let i = i - 16;
                let level = |v: u8| if v == 0 { 0u8 } else { 55 + 40 * v };
                Rgb { r: level(i / 36), g: level((i / 6) % 6), b: level(i % 6) }
            }
            _ => {
                let g = 8 + 10 * (i - 232);
                Rgb { r: g, g, b: g }
            }
        }
    }

    /// The colour a cell attribute stands for, honouring the program's OSC overrides in `colors`.
    pub fn resolve(&self, color: Color, colors: &Colors) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Indexed(i) => colors[i as usize].unwrap_or_else(|| self.palette(i)),
            Color::Named(named) => self.named(named, colors),
        }
    }

    fn named(&self, named: NamedColor, colors: &Colors) -> Rgb {
        let over = colors[named];
        match named {
            NamedColor::Foreground | NamedColor::BrightForeground => over.unwrap_or(self.foreground),
            NamedColor::Background => over.unwrap_or(self.background),
            NamedColor::Cursor => over.unwrap_or(self.cursor),
            NamedColor::DimForeground => {
                over.unwrap_or_else(|| dim(colors[NamedColor::Foreground].unwrap_or(self.foreground), self.background))
            }
            n if (n as usize) < 16 => over.unwrap_or_else(|| self.palette(n as u8)),
            // DimBlack..DimWhite: the normal colour faded towards the background.
            n => {
                let base = n as usize - NamedColor::DimBlack as usize;
                let normal = colors[base].unwrap_or_else(|| self.palette(base as u8));
                over.unwrap_or_else(|| dim(normal, self.background))
            }
        }
    }

    /// The colour reported to a program asking for colour `index` (OSC 4/10/11/12 queries).
    pub fn query(&self, index: usize, colors: &Colors) -> Rgb {
        match index {
            0..=255 => colors[index].unwrap_or_else(|| self.palette(index as u8)),
            i if i == NamedColor::Foreground as usize => colors[i].unwrap_or(self.foreground),
            i if i == NamedColor::Background as usize => colors[i].unwrap_or(self.background),
            i if i == NamedColor::Cursor as usize => colors[i].unwrap_or(self.cursor),
            _ => self.foreground,
        }
    }
}

/// SGR 2 (faint): two thirds of the way from the background to the colour.
pub fn dim(color: Rgb, background: Rgb) -> Rgb {
    let mix = |c: u8, b: u8| ((c as u16 * 2 + b as u16) / 3) as u8;
    Rgb { r: mix(color.r, background.r), g: mix(color.g, background.g), b: mix(color.b, background.b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_has_the_theme_the_cube_and_greys() {
        let t = TermTheme::default();
        assert_eq!(t.palette(1), rgb_hex(DEFAULT_ANSI[1]));
        assert_eq!(t.palette(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(t.palette(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(t.palette(231), Rgb { r: 255, g: 255, b: 255 });
        assert_eq!(t.palette(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(t.palette(255), Rgb { r: 238, g: 238, b: 238 });
    }

    #[test]
    fn named_colours_follow_the_theme_and_overrides() {
        let mut t = TermTheme::default();
        t.ansi[2] = rgb_hex(0x00ff00);
        let mut colors = Colors::default();
        assert_eq!(t.resolve(Color::Named(NamedColor::Green), &colors), rgb_hex(0x00ff00));
        assert_eq!(t.resolve(Color::Named(NamedColor::Foreground), &colors), t.foreground);
        assert_eq!(t.resolve(Color::Named(NamedColor::DimGreen), &colors), dim(rgb_hex(0x00ff00), t.background));
        colors[NamedColor::Background] = Some(rgb_hex(0x123456));
        assert_eq!(t.resolve(Color::Named(NamedColor::Background), &colors), rgb_hex(0x123456));
        assert_eq!(t.query(NamedColor::Background as usize, &colors), rgb_hex(0x123456));
    }
}
