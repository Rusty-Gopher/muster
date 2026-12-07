//! Decodes key bytes for muster's own commands and prompts.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Unknown,
}

const NAMED: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("esc", Key::Esc),
    ("tab", Key::Tab),
    ("shift+tab", Key::BackTab),
    ("backspace", Key::Backspace),
    ("up", Key::Up),
    ("down", Key::Down),
    ("left", Key::Left),
    ("right", Key::Right),
    ("pageup", Key::PageUp),
    ("pagedown", Key::PageDown),
    ("home", Key::Home),
    ("end", Key::End),
    ("space", Key::Char(' ')),
];

fn kitty(params: &[u8]) -> Key {
    let text = std::str::from_utf8(params).unwrap_or("");
    let mut parts = text.split(';');
    let num = |p: Option<&str>| {
        p.and_then(|s| s.split(':').next())
            .and_then(|s| s.parse::<u32>().ok())
    };
    let Some(code) = num(parts.next()) else {
        return Key::Unknown;
    };
    let mods = num(parts.next()).unwrap_or(1).saturating_sub(1);
    let (shift, ctrl) = (mods & 1 != 0, mods & 4 != 0);
    match (code, char::from_u32(code)) {
        (27, _) => Key::Esc,
        (13, _) => Key::Enter,
        (9, _) => {
            if shift {
                Key::BackTab
            } else {
                Key::Tab
            }
        }
        (127, _) => Key::Backspace,
        (_, Some(c)) if ctrl && c.is_ascii_alphabetic() => Key::Ctrl(c.to_ascii_lowercase()),
        (_, Some(c)) if !c.is_control() => {
            Key::Char(if shift { c.to_ascii_uppercase() } else { c })
        }
        _ => Key::Unknown,
    }
}

fn escape(b: &[u8]) -> (Key, usize) {
    let arrow = |c: u8| match c {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'Z' => Key::BackTab,
        _ => Key::Unknown,
    };
    match b.get(1) {
        None | Some(0x1b) => (Key::Esc, 1),
        Some(b'[') => {
            let Some(end) = b[2..].iter().position(|c| (0x40..=0x7e).contains(c)) else {
                return (Key::Unknown, b.len());
            };
            let (params, last) = (&b[2..2 + end], b[2 + end]);
            let key = match (params, last) {
                (b"", c) => arrow(c),
                (b"5", b'~') => Key::PageUp,
                (b"6", b'~') => Key::PageDown,
                (b"1" | b"7", b'~') => Key::Home,
                (b"4" | b"8", b'~') => Key::End,
                (p, b'u') => kitty(p),
                _ => Key::Unknown,
            };
            (key, end + 3)
        }
        Some(b'O') if b.len() >= 3 => (arrow(b[2]), 3),
        Some(_) => (Key::Unknown, 2),
    }
}

/// Decodes the first key in `b` and says how many bytes it took. `b` must not be empty.
pub fn decode(b: &[u8]) -> (Key, usize) {
    match b.first().copied().unwrap_or(0) {
        0x0d | 0x0a => (Key::Enter, 1),
        0x09 => (Key::Tab, 1),
        0x7f | 0x08 => (Key::Backspace, 1),
        0x1b => escape(b),
        c @ 0x01..=0x1a => (Key::Ctrl((c + 0x60) as char), 1),
        c if c < 0x20 => (Key::Unknown, 1),
        c => {
            let len = match c {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            match b
                .get(..len)
                .and_then(|s| std::str::from_utf8(s).ok())
                .and_then(|s| s.chars().next())
            {
                Some(ch) => (Key::Char(ch), len),
                None => (Key::Unknown, 1),
            }
        }
    }
}

/// Reads a key from config text such as `c`, `ctrl+b` or `shift+tab`.
pub fn parse(spec: &str) -> Option<Key> {
    let lower = spec.to_ascii_lowercase();
    if let Some((_, k)) = NAMED.iter().find(|(n, _)| *n == lower) {
        return Some(*k);
    }
    if let Some(rest) = lower.strip_prefix("ctrl+") {
        let mut it = rest.chars();
        return match (it.next(), it.next()) {
            (Some(c), None) if c.is_ascii_lowercase() => Some(Key::Ctrl(c)),
            _ => None,
        };
    }
    let mut it = spec.chars();
    match (it.next(), it.next()) {
        (Some(c), None) if !c.is_control() => Some(Key::Char(c)),
        _ => None,
    }
}

pub fn name(k: Key) -> String {
    match k {
        Key::Char(' ') => "space".into(),
        Key::Char(c) => c.to_string(),
        Key::Ctrl(c) => format!("ctrl+{c}"),
        other => NAMED
            .iter()
            .find(|(_, k)| *k == other)
            .map_or("?", |(n, _)| n)
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr_30_keys_decode() {
        let cases: &[(&[u8], Key, usize)] = &[
            (b"c", Key::Char('c'), 1),
            (b"X", Key::Char('X'), 1),
            (b"\x02", Key::Ctrl('b'), 1),
            (b"\r", Key::Enter, 1),
            (b"\x1b", Key::Esc, 1),
            (b"\x1b[A", Key::Up, 3),
            (b"\x1bOB", Key::Down, 3),
            (b"\x1b[Z", Key::BackTab, 3),
            (b"\x1b[5~", Key::PageUp, 4),
            (b"\x1b[98;5u", Key::Ctrl('b'), 7),
            (b"\x1b[27u", Key::Esc, 5),
            (b"\x1b[113;2u", Key::Char('Q'), 8),
            (b"\x1b[1;5A", Key::Unknown, 6),
            (b"\x1bx", Key::Unknown, 2),
            ("é!".as_bytes(), Key::Char('é'), 2),
            (b"\xff", Key::Unknown, 1),
            (b"\x1b[", Key::Unknown, 2),
        ];
        for (bytes, key, used) in cases {
            assert_eq!(decode(bytes), (*key, *used), "{bytes:?}");
        }
    }

    #[test]
    fn fr_21_key_names_round_trip_and_bad_names_fail() {
        for spec in [
            "c",
            "X",
            "?",
            "-",
            "ctrl+b",
            "shift+tab",
            "enter",
            "space",
            "pageup",
        ] {
            assert_eq!(name(parse(spec).unwrap()), spec);
        }
        for bad in ["", "ctrl+", "ctrl+1", "ctrl+ab", "ab", "alt+x", "\x1b"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }
}
