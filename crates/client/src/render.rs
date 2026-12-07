//! Turns frames into bytes for the outer terminal. Nothing else writes cells (SR-7).

use muster_proto::{Cell, Color, Frame, Rgb, Shape, attr, mode};
use std::io::Write;

const STYLE: u16 = attr::BOLD
    | attr::DIM
    | attr::ITALIC
    | attr::UNDERLINE
    | attr::REVERSE
    | attr::HIDDEN
    | attr::STRIKE;
const MODES: &[(u32, &str, &str)] = &[
    (mode::APP_CURSOR, "\x1b[?1h", "\x1b[?1l"),
    (mode::APP_KEYPAD, "\x1b=", "\x1b>"),
    (mode::MOUSE_CLICK, "\x1b[?1000h", "\x1b[?1000l"),
    (mode::MOUSE_DRAG, "\x1b[?1002h", "\x1b[?1002l"),
    (mode::MOUSE_MOTION, "\x1b[?1003h", "\x1b[?1003l"),
    (mode::MOUSE_SGR, "\x1b[?1006h", "\x1b[?1006l"),
    (mode::FOCUS, "\x1b[?1004h", "\x1b[?1004l"),
];

pub struct Renderer {
    kitty_ok: bool,
    kitty: u8,
    modes: u32,
    shape: Option<Shape>,
    size: (u16, u16),
}

fn printable(c: char) -> char {
    if c.is_control() { ' ' } else { c }
}

fn color(out: &mut Vec<u8>, c: Color, base: u8) {
    let _ = match c {
        Color::Default => write!(out, ";{}", base + 9),
        Color::Indexed(i) if i < 8 => write!(out, ";{}", base + i),
        Color::Indexed(i) if i < 16 => write!(out, ";{}", base + 60 + i - 8),
        Color::Indexed(i) => write!(out, ";{};5;{i}", base + 8),
        Color::Rgb(Rgb(r, g, b)) => write!(out, ";{};2;{r};{g};{b}", base + 8),
    };
}

fn sgr(out: &mut Vec<u8>, c: &Cell) {
    out.extend_from_slice(b"\x1b[0");
    for (bit, code) in [
        (attr::BOLD, 1),
        (attr::DIM, 2),
        (attr::ITALIC, 3),
        (attr::UNDERLINE, 4),
        (attr::REVERSE, 7),
        (attr::HIDDEN, 8),
        (attr::STRIKE, 9),
    ] {
        if c.attrs & bit != 0 {
            let _ = write!(out, ";{code}");
        }
    }
    color(out, c.fg, 30);
    color(out, c.bg, 40);
    out.push(b'm');
}

impl Renderer {
    pub fn new(kitty_ok: bool) -> Self {
        Renderer {
            kitty_ok,
            kitty: 0,
            modes: 0,
            shape: None,
            size: (0, 0),
        }
    }

    /// Appends the bytes that bring the outer terminal up to date with `f`.
    pub fn draw(&mut self, f: &Frame, term: (u16, u16), out: &mut Vec<u8>) {
        out.extend_from_slice(b"\x1b[?2026h\x1b[?25l");
        if self.size != (f.cols, f.rows) {
            self.size = (f.cols, f.rows);
            out.extend_from_slice(b"\x1b[0m\x1b[2J");
        }
        let cols = f.cols.min(term.0) as usize;
        for (y, line) in f.lines.iter().filter(|(y, _)| *y < term.1) {
            let _ = write!(out, "\x1b[{};1H", y + 1);
            let mut style = None;
            for (x, c) in line.iter().enumerate().take(cols) {
                if c.attrs & attr::SPACER != 0 {
                    continue;
                }
                let s = (c.fg, c.bg, c.attrs & STYLE);
                if style != Some(s) {
                    style = Some(s);
                    sgr(out, c);
                }
                let wide = c.attrs & attr::WIDE != 0;
                let ch = if wide && x + 2 > cols {
                    ' '
                } else {
                    printable(c.ch)
                };
                let mut utf8 = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
                let marks = c.comb.iter().filter(|m| **m != '\0' && !m.is_control());
                let mut marked = false;
                for m in marks {
                    marked = true;
                    out.extend_from_slice(m.encode_utf8(&mut utf8).as_bytes());
                }
                // Outer terminals disagree on the width of these; say where the next cell is.
                if (wide || marked || !ch.is_ascii()) && x + 1 + wide as usize <= cols {
                    let _ = write!(out, "\x1b[{}G", x + 2 + wide as usize);
                }
            }
        }
        out.extend_from_slice(b"\x1b[0m");
        if self.shape != Some(f.shape) {
            self.shape = Some(f.shape);
            out.extend_from_slice(match f.shape {
                Shape::Block => b"\x1b[2 q",
                Shape::Underline => b"\x1b[4 q",
                Shape::Beam => b"\x1b[6 q",
            });
        }
        for (bit, on, off) in MODES {
            if (self.modes ^ f.modes) & bit != 0 {
                out.extend_from_slice(if f.modes & bit != 0 { on } else { off }.as_bytes());
            }
        }
        self.modes = f.modes;
        if self.kitty_ok && self.kitty != f.kitty {
            self.kitty = f.kitty;
            let _ = write!(out, "\x1b[={};1u", f.kitty);
        }
        let _ = write!(
            out,
            "\x1b[{};{}H",
            f.cursor.1.min(term.1.saturating_sub(1)) + 1,
            f.cursor.0.min(term.0.saturating_sub(1)) + 1
        );
        if f.modes & mode::CURSOR_VISIBLE != 0 {
            out.extend_from_slice(b"\x1b[?25h");
        }
        out.extend_from_slice(b"\x1b[?2026l");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(cells: Vec<Cell>) -> Frame {
        Frame {
            cols: cells.len() as u16,
            rows: 1,
            lines: vec![(0, cells)],
            modes: mode::CURSOR_VISIBLE,
            ..Frame::default()
        }
    }

    fn draw(f: &Frame, term: (u16, u16)) -> String {
        let mut out = Vec::new();
        Renderer::new(false).draw(f, term, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn sr_07_control_characters_in_cells_are_not_emitted() {
        let bad = [
            '\x1b', '\x07', '\x00', '\u{9b}', '\u{90}', '\r', '\n', '\x7f',
        ];
        let cells: Vec<Cell> = bad
            .iter()
            .map(|&ch| Cell {
                ch,
                comb: ['\x1b', '\u{9d}'],
                ..Cell::default()
            })
            .collect();
        let s = draw(&frame(cells), (80, 24));
        let body = s.replace("\x1b[", "").replace("\x1b", "!");
        assert!(!body.contains('!'), "{s:?}");
        for c in s.chars() {
            assert!(c == '\x1b' || !c.is_control(), "{c:?}");
        }
        assert!(!s.contains("\x1b]") && !s.contains("\x1bP"));
    }

    #[test]
    fn tr_05_styles_and_colours() {
        let c = Cell {
            ch: 'x',
            fg: Color::Indexed(9),
            bg: Color::Rgb(Rgb(1, 2, 3)),
            attrs: attr::BOLD | attr::STRIKE,
            ..Cell::default()
        };
        assert!(draw(&frame(vec![c]), (80, 24)).contains("\x1b[0;1;9;91;48;2;1;2;3mx"));
        let c = Cell {
            ch: 'y',
            fg: Color::Indexed(200),
            bg: Color::Indexed(3),
            attrs: attr::ITALIC | attr::UNDERLINE | attr::REVERSE,
            ..Cell::default()
        };
        assert!(draw(&frame(vec![c]), (80, 24)).contains("\x1b[0;3;4;7;38;5;200;43my"));
    }

    #[test]
    fn tr_06_wide_cell_is_followed_by_a_column_move() {
        let wide = Cell {
            ch: '日',
            attrs: attr::WIDE,
            ..Cell::default()
        };
        let spacer = Cell {
            attrs: attr::SPACER,
            ..Cell::default()
        };
        let s = draw(
            &frame(vec![
                wide,
                spacer,
                Cell {
                    ch: 'a',
                    ..Cell::default()
                },
            ]),
            (80, 24),
        );
        assert!(s.contains("日\x1b[3Ga"), "{s:?}");
    }

    #[test]
    fn tr_09_frame_larger_than_terminal_is_clipped() {
        let mut f = frame(vec![
            Cell {
                ch: 'a',
                ..Cell::default()
            };
            10
        ]);
        f.lines.push((
            1,
            vec![
                Cell {
                    ch: 'b',
                    ..Cell::default()
                };
                10
            ],
        ));
        f.rows = 2;
        f.cursor = (9, 1);
        let s = draw(&f, (4, 1));
        assert_eq!(s.matches('a').count(), 4);
        assert!(!s.contains('b'));
        assert!(s.contains("\x1b[1;4H"));
    }

    #[test]
    fn tr_07_modes_are_mirrored_once() {
        let mut r = Renderer::new(true);
        let mut f = frame(vec![Cell::default()]);
        f.modes |= mode::MOUSE_CLICK | mode::MOUSE_SGR | mode::APP_CURSOR;
        f.kitty = 5;
        let mut a = Vec::new();
        r.draw(&f, (80, 24), &mut a);
        let a = String::from_utf8(a).unwrap();
        assert!(
            a.contains("\x1b[?1000h")
                && a.contains("\x1b[?1006h")
                && a.contains("\x1b[?1h")
                && a.contains("\x1b[=5;1u")
        );
        let mut b = Vec::new();
        r.draw(&f, (80, 24), &mut b);
        assert!(!String::from_utf8(b).unwrap().contains("\x1b[?1000h"));
        f.modes = mode::CURSOR_VISIBLE;
        f.kitty = 0;
        let mut c = Vec::new();
        r.draw(&f, (80, 24), &mut c);
        let c = String::from_utf8(c).unwrap();
        assert!(c.contains("\x1b[?1000l") && c.contains("\x1b[?1l") && c.contains("\x1b[=0;1u"));
    }
}
