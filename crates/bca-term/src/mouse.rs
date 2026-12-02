//! xterm mouse reporting: the bytes a program that enabled mouse tracking receives.

use crate::keys::KeyMods;

/// The button part of a mouse report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButtonCode {
    Left,
    Middle,
    Right,
    /// Motion with no button held (any-event tracking).
    None,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

impl MouseButtonCode {
    fn base(self) -> u8 {
        match self {
            MouseButtonCode::Left => 0,
            MouseButtonCode::Middle => 1,
            MouseButtonCode::Right => 2,
            MouseButtonCode::None => 3,
            MouseButtonCode::WheelUp => 64,
            MouseButtonCode::WheelDown => 65,
            MouseButtonCode::WheelLeft => 66,
            MouseButtonCode::WheelRight => 67,
        }
    }
}

/// What happened to the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

fn code(button: MouseButtonCode, action: MouseAction, mods: KeyMods) -> u8 {
    let mut code = button.base();
    if mods.shift {
        code += 4;
    }
    if mods.alt {
        code += 8;
    }
    if mods.ctrl {
        code += 16;
    }
    if action == MouseAction::Motion {
        code += 32;
    }
    code
}

/// SGR (1006) report: `CSI < b ; col ; row M|m`, 1-based cell coordinates, `m` for a release.
pub fn sgr_report(button: MouseButtonCode, action: MouseAction, col: usize, row: usize, mods: KeyMods) -> Vec<u8> {
    let end = if action == MouseAction::Release { 'm' } else { 'M' };
    format!("\x1b[<{};{};{}{end}", code(button, action, mods), col + 1, row + 1).into_bytes()
}

/// Legacy X10/normal report: `CSI M b x y`, each value + 32. Releases report button 3. With `utf8` (mode 1005)
/// coordinates beyond 95 are UTF-8 encoded; without it they can't be reported past column/row 223 (`None`).
pub fn normal_report(
    button: MouseButtonCode,
    action: MouseAction,
    col: usize,
    row: usize,
    mods: KeyMods,
    utf8: bool,
) -> Option<Vec<u8>> {
    let button = if action == MouseAction::Release { MouseButtonCode::None } else { button };
    let mut out = b"\x1b[M".to_vec();
    out.push(32 + code(button, action, mods));
    for v in [col + 1, row + 1] {
        let v = 32 + v;
        if utf8 && v >= 128 {
            let c = char::from_u32(v as u32)?;
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        } else if v <= 255 {
            out.push(v as u8);
        } else {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sgr_press_release_and_motion() {
        let none = KeyMods::NONE;
        assert_eq!(sgr_report(MouseButtonCode::Left, MouseAction::Press, 0, 0, none), b"\x1b[<0;1;1M");
        assert_eq!(sgr_report(MouseButtonCode::Left, MouseAction::Release, 4, 9, none), b"\x1b[<0;5;10m");
        assert_eq!(sgr_report(MouseButtonCode::Right, MouseAction::Press, 199, 59, none), b"\x1b[<2;200;60M");
        assert_eq!(sgr_report(MouseButtonCode::Middle, MouseAction::Press, 1, 1, none), b"\x1b[<1;2;2M");
        assert_eq!(sgr_report(MouseButtonCode::Left, MouseAction::Motion, 2, 3, none), b"\x1b[<32;3;4M");
        assert_eq!(sgr_report(MouseButtonCode::None, MouseAction::Motion, 2, 3, none), b"\x1b[<35;3;4M");
        assert_eq!(sgr_report(MouseButtonCode::WheelUp, MouseAction::Press, 0, 0, none), b"\x1b[<64;1;1M");
        assert_eq!(sgr_report(MouseButtonCode::WheelDown, MouseAction::Press, 0, 0, none), b"\x1b[<65;1;1M");
    }

    #[test]
    fn sgr_modifiers() {
        let m = |shift, alt, ctrl| KeyMods { shift, alt, ctrl };
        assert_eq!(sgr_report(MouseButtonCode::Left, MouseAction::Press, 0, 0, m(true, false, false)), b"\x1b[<4;1;1M");
        assert_eq!(sgr_report(MouseButtonCode::Left, MouseAction::Press, 0, 0, m(false, true, false)), b"\x1b[<8;1;1M");
        assert_eq!(
            sgr_report(MouseButtonCode::Left, MouseAction::Press, 0, 0, m(false, false, true)),
            b"\x1b[<16;1;1M"
        );
        assert_eq!(
            sgr_report(MouseButtonCode::WheelUp, MouseAction::Press, 0, 0, m(true, true, true)),
            b"\x1b[<92;1;1M"
        );
    }

    #[test]
    fn normal_encoding() {
        let none = KeyMods::NONE;
        assert_eq!(normal_report(MouseButtonCode::Left, MouseAction::Press, 0, 0, none, false).unwrap(), b"\x1b[M !!");
        assert_eq!(
            normal_report(MouseButtonCode::Left, MouseAction::Release, 0, 0, none, false).unwrap(),
            b"\x1b[M#!!"
        );
        assert_eq!(
            normal_report(MouseButtonCode::Left, MouseAction::Press, 222, 0, none, false).unwrap(),
            b"\x1b[M \xff!"
        );
        assert_eq!(normal_report(MouseButtonCode::Left, MouseAction::Press, 223, 0, none, false), None);
        let utf8 = normal_report(MouseButtonCode::Left, MouseAction::Press, 300, 0, none, true).unwrap();
        assert_eq!(&utf8[..4], b"\x1b[M ");
        assert_eq!(std::str::from_utf8(&utf8[4..]).unwrap(), "\u{14d}!");
    }
}
