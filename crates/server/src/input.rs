//! Splits the client's raw input into keys, pastes, mouse reports and the prefix.

use muster_proto::MAX_PASTE;

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MOUSE_START: &[u8] = b"\x1b[<";
const MOUSE_MAX: usize = 20;
const SCROLL_KEYS: [(&[u8], Scroll); 4] = [
    (b"\x1b[5;2~", Scroll::PageUp),
    (b"\x1b[6;2~", Scroll::PageDown),
    (b"\x1b[1;2H", Scroll::Top),
    (b"\x1b[1;2F", Scroll::Bottom),
];

/// Shift with a page key, Home or End: scrolls without the prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    PageUp,
    PageDown,
    Top,
    Bottom,
}

impl Scroll {
    /// The key as the terminal sent it, for a program that gets it after all.
    pub fn bytes(self) -> Vec<u8> {
        SCROLL_KEYS
            .iter()
            .find(|(_, s)| *s == self)
            .map_or(Vec::new(), |(b, _)| b.to_vec())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mouse {
    pub button: u16,
    pub x: u16,
    pub y: u16,
    pub release: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Token {
    Raw(Vec<u8>),
    Paste(Vec<u8>),
    PasteTooLarge,
    Prefix,
    Mouse(Mouse),
    Scroll(Scroll),
}

#[derive(PartialEq, Eq)]
enum State {
    Normal,
    Paste,
}

pub struct Input {
    prefix: u8,
    prefix_kitty: Vec<u8>,
    state: State,
    pending: Vec<u8>,
    paste: Vec<u8>,
    overflow: bool,
}

enum Hit {
    Prefix(usize),
    Paste,
    Mouse,
    Scroll(&'static [u8], Scroll),
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Length of the longest tail of `buf` that could be the start of `pat`.
fn partial(buf: &[u8], pat: &[u8]) -> usize {
    (1..pat.len().min(buf.len() + 1))
        .rev()
        .find(|&n| buf.ends_with(&pat[..n]))
        .unwrap_or(0)
}

/// Parses the part of an SGR mouse report after `ESC [ <`. `None` inside means more bytes are needed.
fn mouse(body: &[u8]) -> Result<Option<(Mouse, usize)>, ()> {
    let Some(end) = body
        .iter()
        .take(MOUSE_MAX)
        .position(|b| *b == b'M' || *b == b'm')
    else {
        let plausible =
            body.len() < MOUSE_MAX && body.iter().all(|b| b.is_ascii_digit() || *b == b';');
        return if plausible { Ok(None) } else { Err(()) };
    };
    let text = std::str::from_utf8(&body[..end]).map_err(|_| ())?;
    let mut n = text.split(';').map(|p| p.parse::<u16>());
    match (n.next(), n.next(), n.next(), n.next()) {
        (Some(Ok(button)), Some(Ok(x)), Some(Ok(y)), None) if x > 0 && y > 0 => Ok(Some((
            Mouse {
                button,
                x: x - 1,
                y: y - 1,
                release: body[end] == b'm',
            },
            end + 1,
        ))),
        _ => Err(()),
    }
}

impl Input {
    pub fn new(prefix: u8) -> Self {
        let mut i = Input {
            prefix: 0,
            prefix_kitty: Vec::new(),
            state: State::Normal,
            pending: Vec::new(),
            paste: Vec::new(),
            overflow: false,
        };
        i.set_prefix(prefix);
        i
    }

    /// `prefix` is a control byte such as 0x02 for ctrl+b.
    pub fn set_prefix(&mut self, prefix: u8) {
        self.prefix = prefix;
        self.prefix_kitty = format!("\x1b[{};5u", prefix as u32 + 0x60).into_bytes();
    }

    /// True when bytes are held back waiting to see whether a marker completes.
    pub fn has_pending(&self) -> bool {
        self.state == State::Normal && !self.pending.is_empty()
    }

    /// Releases held bytes after a pause: they were a key, not a marker.
    pub fn flush(&mut self) -> Vec<Token> {
        if self.has_pending() {
            vec![Token::Raw(std::mem::take(&mut self.pending))]
        } else {
            Vec::new()
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<Token> {
        self.pending.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            if self.state == State::Paste {
                let (take, done) = match find(&self.pending, PASTE_END) {
                    Some(i) => (i, true),
                    None => (
                        self.pending.len() - partial(&self.pending, PASTE_END),
                        false,
                    ),
                };
                if self.paste.len() + take > MAX_PASTE {
                    self.overflow = true;
                    self.paste = Vec::new();
                } else if !self.overflow {
                    self.paste.extend_from_slice(&self.pending[..take]);
                }
                self.pending.drain(..take);
                if !done {
                    return out;
                }
                self.pending.drain(..PASTE_END.len());
                let data = std::mem::take(&mut self.paste);
                out.push(if std::mem::take(&mut self.overflow) {
                    Token::PasteTooLarge
                } else {
                    Token::Paste(data)
                });
                self.state = State::Normal;
                continue;
            }
            let hits = [
                find(&self.pending, &[self.prefix]).map(|i| (i, Hit::Prefix(1))),
                find(&self.pending, &self.prefix_kitty)
                    .map(|i| (i, Hit::Prefix(self.prefix_kitty.len()))),
                find(&self.pending, PASTE_START).map(|i| (i, Hit::Paste)),
                find(&self.pending, MOUSE_START).map(|i| (i, Hit::Mouse)),
            ];
            let scrolls = SCROLL_KEYS
                .iter()
                .map(|(b, s)| find(&self.pending, b).map(|i| (i, Hit::Scroll(b, *s))));
            let first = hits.into_iter().chain(scrolls).flatten();
            let Some((i, hit)) = first.min_by_key(|h| h.0) else {
                let keep = [PASTE_START, MOUSE_START, &self.prefix_kitty]
                    .into_iter()
                    .chain(SCROLL_KEYS.iter().map(|(b, _)| *b))
                    .map(|p| partial(&self.pending, p))
                    .max()
                    .unwrap_or(0);
                let cut = self.pending.len() - keep;
                if cut > 0 {
                    out.push(Token::Raw(self.pending.drain(..cut).collect()));
                }
                return out;
            };
            if i > 0 {
                out.push(Token::Raw(self.pending.drain(..i).collect()));
            }
            match hit {
                Hit::Prefix(len) => {
                    self.pending.drain(..len);
                    out.push(Token::Prefix);
                }
                Hit::Scroll(bytes, key) => {
                    self.pending.drain(..bytes.len());
                    out.push(Token::Scroll(key));
                }
                Hit::Paste => {
                    self.pending.drain(..PASTE_START.len());
                    self.state = State::Paste;
                }
                Hit::Mouse => match mouse(&self.pending[MOUSE_START.len()..]) {
                    Ok(Some((m, used))) => {
                        self.pending.drain(..MOUSE_START.len() + used);
                        out.push(Token::Mouse(m));
                    }
                    Ok(None) => return out,
                    Err(()) => out.push(Token::Raw(
                        self.pending.drain(..MOUSE_START.len()).collect(),
                    )),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> Vec<Token> {
        let mut i = Input::new(2);
        let mut out: Vec<Token> = chunks.iter().flat_map(|c| i.feed(c)).collect();
        out.extend(i.flush());
        out
    }

    fn raw(a: &[Token]) -> Vec<u8> {
        a.iter()
            .flat_map(|a| {
                if let Token::Raw(b) = a {
                    b.clone()
                } else {
                    Vec::new()
                }
            })
            .collect()
    }

    #[test]
    fn tr_07_unbound_keys_pass_unchanged() {
        let keys: &[u8] = b"ls -la\r\x1b[A\x1bOP\x1b[13;2u\x03\x1a\x1b\x7f\xc3\xa9\x1b[1;5C\x1b[<";
        assert_eq!(raw(&run(&[keys])), keys);
        let split: Vec<&[u8]> = keys.chunks(1).collect();
        assert_eq!(raw(&run(&split)), keys);
        assert!(run(&[keys]).iter().all(|t| matches!(t, Token::Raw(_))));
    }

    #[test]
    fn tr_07_prefix_is_found_in_both_forms() {
        assert_eq!(
            run(&[b"a\x02b"]),
            vec![
                Token::Raw(b"a".to_vec()),
                Token::Prefix,
                Token::Raw(b"b".to_vec())
            ]
        );
        assert_eq!(
            run(&[b"\x1b[98;", b"5uq"]),
            vec![Token::Prefix, Token::Raw(b"q".to_vec())]
        );
        let mut i = Input::new(1);
        assert_eq!(
            i.feed(b"\x02\x01\x1b[97;5u"),
            vec![Token::Raw(vec![2]), Token::Prefix, Token::Prefix]
        );
    }

    #[test]
    fn tr_11_scroll_keys_are_found_whole_and_split_and_never_in_a_paste() {
        for (bytes, key) in SCROLL_KEYS {
            assert_eq!(key.bytes(), bytes);
            let want = vec![
                Token::Raw(b"a".to_vec()),
                Token::Scroll(key),
                Token::Raw(b"b".to_vec()),
            ];
            assert_eq!(run(&[b"a", bytes, b"b"]), want);
            let (x, y) = bytes.split_at(3);
            assert_eq!(run(&[b"a", x, y, b"b"]), want);
            let pasted = [PASTE_START, bytes, PASTE_END].concat();
            assert_eq!(run(&[&pasted]), vec![Token::Paste(bytes.to_vec())]);
        }
        let plain: &[u8] = b"\x1b[5~\x1b[6~\x1b[H\x1b[F\x1b[5;5~\x1b[1;2A";
        assert_eq!(raw(&run(&[plain])), plain);
    }

    #[test]
    fn tr_07_lone_escape_is_released_by_flush() {
        let mut i = Input::new(2);
        assert_eq!(i.feed(b"\x1b"), vec![]);
        assert!(i.has_pending());
        assert_eq!(i.flush(), vec![Token::Raw(vec![0x1b])]);
    }

    #[test]
    fn tr_10_paste_is_collected_across_reads() {
        assert_eq!(
            run(&[b"x\x1b[20", b"0~hello \x02q\x1b[<0;1;1M\x1b[2", b"01~y"]),
            vec![
                Token::Raw(b"x".to_vec()),
                Token::Paste(b"hello \x02q\x1b[<0;1;1M".to_vec()),
                Token::Raw(b"y".to_vec())
            ]
        );
    }

    #[test]
    fn tr_10_oversized_paste_is_refused() {
        let mut i = Input::new(2);
        i.feed(PASTE_START);
        let chunk = vec![b'a'; 1 << 20];
        for _ in 0..17 {
            assert_eq!(i.feed(&chunk), vec![]);
        }
        assert_eq!(
            i.feed(b"\x1b[201~ok"),
            vec![Token::PasteTooLarge, Token::Raw(b"ok".to_vec())]
        );
    }

    #[test]
    fn fr_08_mouse_reports_are_parsed() {
        let m = |button, x, y, release| {
            Token::Mouse(Mouse {
                button,
                x,
                y,
                release,
            })
        };
        assert_eq!(
            run(&[b"\x1b[<0;10;5M\x1b[<0;10;5m\x1b[<64;1;1M"]),
            vec![m(0, 9, 4, false), m(0, 9, 4, true), m(64, 0, 0, false)]
        );
        assert_eq!(
            run(&[b"\x1b[<65;1", b"00;2", b"0M"]),
            vec![m(65, 99, 19, false)]
        );
    }

    #[test]
    fn fr_08_malformed_mouse_reports_are_not_mouse() {
        for bad in [
            &b"\x1b[<0;0;5M"[..],
            b"\x1b[<0;5M",
            b"\x1b[<0;1;2;3M",
            b"\x1b[<a;1;1M",
            b"\x1b[<99999999999999999999999M",
            b"\x1b[<0;1;99999M",
        ] {
            let t = run(&[bad]);
            assert!(
                t.iter().all(|t| matches!(t, Token::Raw(_))),
                "{bad:?} {t:?}"
            );
            assert_eq!(raw(&t), bad);
        }
    }
}
