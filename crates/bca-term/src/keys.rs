//! xterm key encoding: what a key press sends to the program.
//!
//! Key names are gpui's (`"up"`, `"f5"`, `"pageup"`, `"a"`, `"["`…). Text that a key types on its own (letters,
//! shifted symbols, AltGr characters, IME results) normally reaches the terminal through gpui's text input path
//! instead; [`encode_key`] still encodes it so callers without an input handler work too.

/// Modifier keys that change what xterm sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyMods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyMods {
    pub const NONE: KeyMods = KeyMods { ctrl: false, alt: false, shift: false };

    /// xterm's modifier parameter: 1 + Shift(1) + Alt(2) + Ctrl(4).
    pub fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }

    pub fn any(self) -> bool {
        self.ctrl || self.alt || self.shift
    }
}

/// Keys sent as `CSI n ~` (VT220 editing and function keys).
fn tilde_code(key: &str) -> Option<u8> {
    Some(match key {
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "f5" => 15,
        "f6" => 17,
        "f7" => 18,
        "f8" => 19,
        "f9" => 20,
        "f10" => 21,
        "f11" => 23,
        "f12" => 24,
        "f13" => 25,
        "f14" => 26,
        "f15" => 28,
        "f16" => 29,
        "f17" => 31,
        "f18" => 32,
        "f19" => 33,
        "f20" => 34,
        _ => return None,
    })
}

/// The control character Ctrl+`c` sends, xterm style; `None` when Ctrl doesn't change the key.
fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | '2' | ' ' | '`' => 0x00,
        '[' | '3' | '{' => 0x1b,
        '\\' | '4' | '|' => 0x1c,
        ']' | '5' | '}' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// What a key press sends to the program, xterm style, or `None` when the terminal leaves the key alone.
///
/// `app_cursor` is DECCKM (application cursor keys): unmodified arrows, Home and End then send SS3 instead of CSI.
/// Ctrl+Shift+letter, Ctrl+Tab and bare modifier keys are deliberately `None` so the host application gets them.
pub fn encode_key(key: &str, key_char: Option<&str>, mods: KeyMods, app_cursor: bool) -> Option<Vec<u8>> {
    let esc = |s: String| Some(s.into_bytes());
    let alt_prefix = |mut bytes: Vec<u8>| {
        if mods.alt {
            bytes.insert(0, 0x1b);
        }
        Some(bytes)
    };

    // Cursor keys, Home and End: CSI X / SS3 X, CSI 1;m X with modifiers.
    let cursor_letter = match key {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(letter) = cursor_letter {
        return if mods.any() {
            esc(format!("\x1b[1;{}{letter}", mods.param()))
        } else if app_cursor {
            esc(format!("\x1bO{letter}"))
        } else {
            esc(format!("\x1b[{letter}"))
        };
    }

    // F1–F4: SS3 P..S, CSI 1;m P..S with modifiers.
    let pf = match key {
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    };
    if let Some(letter) = pf {
        return if mods.any() {
            esc(format!("\x1b[1;{}{letter}", mods.param()))
        } else {
            esc(format!("\x1bO{letter}"))
        };
    }

    if let Some(code) = tilde_code(key) {
        return if mods.any() { esc(format!("\x1b[{code};{}~", mods.param())) } else { esc(format!("\x1b[{code}~")) };
    }

    match key {
        // Shift+Enter: ESC CR, the newline agent CLIs read (what Claude Code's /terminal-setup binds it to); a plain
        // CR would submit. tmux passes it through without extended keys.
        "enter" if mods.shift => return Some(b"\x1b\r".to_vec()),
        "enter" => return alt_prefix(b"\r".to_vec()),
        "escape" => return alt_prefix(b"\x1b".to_vec()),
        "backspace" => return alt_prefix(vec![if mods.ctrl { 0x08 } else { 0x7f }]),
        "tab" if mods.ctrl => return None,
        "tab" if mods.shift => return alt_prefix(b"\x1b[Z".to_vec()),
        "tab" => return alt_prefix(b"\t".to_vec()),
        "space" if mods.ctrl => return alt_prefix(vec![0]),
        "space" => return alt_prefix(b" ".to_vec()),
        _ => {}
    }

    // A single-character key: Ctrl turns it into a control byte, Alt prefixes ESC.
    let mut chars = key.chars();
    let single = match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    };
    if mods.ctrl {
        let c = single?;
        if mods.shift && c.is_ascii_alphabetic() {
            // Ctrl+Shift+letter belongs to the application (copy/paste and its own shortcuts).
            return None;
        }
        return match control_byte(c) {
            Some(b) => alt_prefix(vec![b]),
            // Ctrl+1, Ctrl+. …: xterm sends the plain character.
            None => alt_prefix(key_char.map(|s| s.as_bytes().to_vec()).unwrap_or_else(|| c.to_string().into_bytes())),
        };
    }
    let text = match key_char {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => {
            let c = single?;
            if mods.shift { c.to_uppercase().collect() } else { c.to_string() }
        }
    };
    alt_prefix(text.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: KeyMods = KeyMods { ctrl: false, alt: false, shift: true };
    const ALT: KeyMods = KeyMods { ctrl: false, alt: true, shift: false };
    const CTRL: KeyMods = KeyMods { ctrl: true, alt: false, shift: false };

    fn enc(key: &str, ch: Option<&str>, mods: KeyMods) -> Option<String> {
        encode_key(key, ch, mods, false).map(|b| String::from_utf8(b).unwrap())
    }

    fn all_mods() -> Vec<KeyMods> {
        let mut v = Vec::new();
        for bits in 0..8u8 {
            v.push(KeyMods { shift: bits & 1 != 0, alt: bits & 2 != 0, ctrl: bits & 4 != 0 });
        }
        v
    }

    #[test]
    fn modifier_parameter_is_xterms() {
        let params: Vec<u8> = all_mods().iter().map(|m| m.param()).collect();
        assert_eq!(params, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn cursor_keys_in_every_modifier_combination() {
        for (key, letter) in [("up", 'A'), ("down", 'B'), ("right", 'C'), ("left", 'D'), ("home", 'H'), ("end", 'F')] {
            assert_eq!(enc(key, None, KeyMods::NONE).unwrap(), format!("\x1b[{letter}"));
            assert_eq!(
                encode_key(key, None, KeyMods::NONE, true).unwrap(),
                format!("\x1bO{letter}").into_bytes(),
                "DECCKM"
            );
            for m in all_mods().into_iter().filter(|m| m.any()) {
                let want = format!("\x1b[1;{}{letter}", m.param());
                assert_eq!(enc(key, None, m).unwrap(), want, "{key} {m:?}");
                // Modified cursor keys ignore DECCKM.
                assert_eq!(encode_key(key, None, m, true).unwrap(), want.into_bytes());
            }
        }
        assert_eq!(enc("up", None, CTRL).unwrap(), "\x1b[1;5A");
        assert_eq!(enc("left", None, KeyMods { ctrl: true, shift: true, alt: false }).unwrap(), "\x1b[1;6D");
    }

    #[test]
    fn function_keys_f1_to_f12() {
        let plain = [
            ("f1", "\x1bOP"),
            ("f2", "\x1bOQ"),
            ("f3", "\x1bOR"),
            ("f4", "\x1bOS"),
            ("f5", "\x1b[15~"),
            ("f6", "\x1b[17~"),
            ("f7", "\x1b[18~"),
            ("f8", "\x1b[19~"),
            ("f9", "\x1b[20~"),
            ("f10", "\x1b[21~"),
            ("f11", "\x1b[23~"),
            ("f12", "\x1b[24~"),
        ];
        for (key, want) in plain {
            assert_eq!(enc(key, None, KeyMods::NONE).unwrap(), want);
        }
        for m in all_mods().into_iter().filter(|m| m.any()) {
            let p = m.param();
            assert_eq!(enc("f1", None, m).unwrap(), format!("\x1b[1;{p}P"));
            assert_eq!(enc("f4", None, m).unwrap(), format!("\x1b[1;{p}S"));
            assert_eq!(enc("f5", None, m).unwrap(), format!("\x1b[15;{p}~"));
            assert_eq!(enc("f12", None, m).unwrap(), format!("\x1b[24;{p}~"));
        }
    }

    #[test]
    fn editing_keys() {
        assert_eq!(enc("insert", None, KeyMods::NONE).unwrap(), "\x1b[2~");
        assert_eq!(enc("delete", None, KeyMods::NONE).unwrap(), "\x1b[3~");
        assert_eq!(enc("pageup", None, KeyMods::NONE).unwrap(), "\x1b[5~");
        assert_eq!(enc("pagedown", None, KeyMods::NONE).unwrap(), "\x1b[6~");
        assert_eq!(enc("delete", None, CTRL).unwrap(), "\x1b[3;5~");
        assert_eq!(enc("pageup", None, SHIFT).unwrap(), "\x1b[5;2~");
        assert_eq!(enc("enter", None, KeyMods::NONE).unwrap(), "\r");
        assert_eq!(enc("enter", None, ALT).unwrap(), "\x1b\r");
        assert_eq!(enc("enter", None, SHIFT).unwrap(), "\x1b\r");
        assert_eq!(enc("backspace", None, KeyMods::NONE).unwrap(), "\x7f");
        assert_eq!(enc("backspace", None, CTRL).unwrap(), "\x08");
        assert_eq!(enc("backspace", None, ALT).unwrap(), "\x1b\x7f");
        assert_eq!(enc("tab", None, KeyMods::NONE).unwrap(), "\t");
        assert_eq!(enc("tab", None, SHIFT).unwrap(), "\x1b[Z");
        assert_eq!(enc("tab", None, CTRL), None, "Ctrl+Tab is the host's");
        assert_eq!(enc("escape", None, KeyMods::NONE).unwrap(), "\x1b");
        assert_eq!(enc("escape", None, ALT).unwrap(), "\x1b\x1b");
        assert_eq!(enc("space", Some(" "), KeyMods::NONE).unwrap(), " ");
        assert_eq!(enc("space", Some(" "), CTRL).unwrap(), "\0");
        assert_eq!(enc("space", Some(" "), ALT).unwrap(), "\x1b ");
    }

    #[test]
    fn control_letters_reach_the_program() {
        for (i, c) in ('a'..='z').enumerate() {
            let key = c.to_string();
            assert_eq!(encode_key(&key, None, CTRL, false), Some(vec![i as u8 + 1]), "Ctrl+{c}");
            assert_eq!(
                encode_key(&key, None, KeyMods { ctrl: true, alt: true, shift: false }, false),
                Some(vec![0x1b, i as u8 + 1])
            );
            assert_eq!(
                encode_key(&key, None, KeyMods { ctrl: true, alt: false, shift: true }, false),
                None,
                "Ctrl+Shift+{c}"
            );
        }
        assert_eq!(encode_key("d", Some("d"), CTRL, false), Some(vec![4]));
        assert_eq!(encode_key("w", None, CTRL, false), Some(vec![0x17]));
        assert_eq!(encode_key("k", None, CTRL, false), Some(vec![0x0b]));
        assert_eq!(encode_key("j", None, CTRL, false), Some(vec![0x0a]));
    }

    #[test]
    fn control_symbols() {
        let cases = [
            ("[", 0x1b),
            ("]", 0x1d),
            ("\\", 0x1c),
            ("/", 0x1f),
            ("-", 0x1f),
            ("_", 0x1f),
            ("@", 0x00),
            ("2", 0x00),
            ("^", 0x1e),
            ("6", 0x1e),
            ("3", 0x1b),
            ("4", 0x1c),
            ("5", 0x1d),
            ("7", 0x1f),
            ("8", 0x7f),
            ("?", 0x7f),
        ];
        for (key, byte) in cases {
            assert_eq!(encode_key(key, None, CTRL, false), Some(vec![byte]), "Ctrl+{key}");
            assert_eq!(
                encode_key(key, None, KeyMods { ctrl: true, alt: true, shift: false }, false),
                Some(vec![0x1b, byte])
            );
        }
        assert_eq!(enc("1", Some("1"), CTRL).unwrap(), "1");
    }

    #[test]
    fn text_and_alt() {
        assert_eq!(enc("a", Some("a"), KeyMods::NONE).unwrap(), "a");
        assert_eq!(enc("a", Some("A"), SHIFT).unwrap(), "A");
        assert_eq!(enc("x", Some("x"), ALT).unwrap(), "\x1bx");
        assert_eq!(enc("x", Some("X"), KeyMods { alt: true, shift: true, ctrl: false }).unwrap(), "\x1bX");
        assert_eq!(enc("x", None, ALT).unwrap(), "\x1bx");
        assert_eq!(enc("a", Some("中"), KeyMods::NONE).unwrap(), "中");
        assert_eq!(enc("shift", None, SHIFT), None);
        assert_eq!(enc("control", None, CTRL), None);
    }
}
