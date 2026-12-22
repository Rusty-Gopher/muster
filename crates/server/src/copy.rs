//! Keyboard copy mode and scrollback search (FR-6, FR-7).

use crate::keys::Key;
use muster_term::Pane;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    /// 0 is the top of the live screen; negative lines are scrollback.
    pub line: i32,
    pub col: usize,
    pub anchor: Option<(i32, usize)>,
    pub query: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Exit,
    Yank(String),
    AskSearch,
    NotFound,
}

impl Copy {
    pub fn start(p: &Pane) -> Copy {
        let snap = p.snapshot();
        Copy {
            line: snap.cursor.1 as i32 - p.offset() as i32,
            col: snap.cursor.0 as usize,
            anchor: None,
            query: String::new(),
        }
    }

    /// Selection ends in reading order, both inclusive.
    pub fn selection(&self) -> Option<((i32, usize), (i32, usize))> {
        let (a, b) = (self.anchor?, (self.line, self.col));
        Some(if a <= b { (a, b) } else { (b, a) })
    }

    pub(crate) fn reveal(&self, p: &mut Pane) {
        let rows = p.size().1 as i32;
        let offset = p.offset() as i32;
        let wanted = if self.line < -offset {
            -self.line
        } else if self.line > rows - 1 - offset {
            rows - 1 - self.line
        } else {
            offset
        };
        p.scroll_bottom();
        p.scroll(wanted.max(0));
    }

    fn step(&mut self, p: &Pane, lines: i32, cols: i32) {
        let (width, rows) = p.size();
        self.line = (self.line + lines).clamp(-(p.history() as i32), rows as i32 - 1);
        self.col = (self.col as i32 + cols).clamp(0, width as i32 - 1) as usize;
    }

    pub fn key(&mut self, p: &mut Pane, key: Key) -> Outcome {
        let page = p.size().1 as i32;
        let far = 1 << 20;
        match key {
            Key::Esc | Key::Char('q') | Key::Ctrl('c') => {
                p.scroll_bottom();
                return Outcome::Exit;
            }
            Key::Char('h') | Key::Left => self.step(p, 0, -1),
            Key::Char('l') | Key::Right => self.step(p, 0, 1),
            Key::Char('k') | Key::Up => self.step(p, -1, 0),
            Key::Char('j') | Key::Down => self.step(p, 1, 0),
            Key::PageUp | Key::Ctrl('b') => self.step(p, -page, 0),
            Key::PageDown | Key::Ctrl('f') => self.step(p, page, 0),
            Key::Ctrl('u') => self.step(p, -page / 2, 0),
            Key::Ctrl('d') => self.step(p, page / 2, 0),
            Key::Char('0') | Key::Home => self.col = 0,
            Key::Char('$') | Key::End => self.col = text_end(p, self.line),
            Key::Char('g') => self.step(p, -far, -far),
            Key::Char('G') => self.step(p, far, -far),
            Key::Char('v') | Key::Char(' ') => {
                self.anchor = if self.anchor.is_some() {
                    None
                } else {
                    Some((self.line, self.col))
                }
            }
            Key::Char('/') => return Outcome::AskSearch,
            Key::Char('n') | Key::Char('N') => {
                if !self.search(p, key == Key::Char('N')) {
                    return Outcome::NotFound;
                }
            }
            Key::Char('y') | Key::Enter => {
                if let Some((a, b)) = self.selection() {
                    p.scroll_bottom();
                    return Outcome::Yank(text(p, a, b));
                }
            }
            _ => {}
        }
        self.reveal(p);
        Outcome::Stay
    }

    /// Moves to the next match: older by default, newer when asked.
    pub fn search(&mut self, p: &mut Pane, newer: bool) -> bool {
        let fold = !self.query.chars().any(char::is_uppercase);
        let needle: Vec<char> = self.query.chars().collect();
        if needle.is_empty() {
            return false;
        }
        let (top, bottom) = (-(p.history() as i32), p.size().1 as i32 - 1);
        let mut line = self.line;
        let mut first = true;
        while (top..=bottom).contains(&line) {
            let cells: Vec<(usize, char)> = p
                .line_text(line)
                .into_iter()
                .enumerate()
                .filter(|(_, c)| *c != '\0')
                .map(|(i, c)| {
                    (
                        i,
                        if fold {
                            c.to_lowercase().next().unwrap_or(c)
                        } else {
                            c
                        },
                    )
                })
                .collect();
            let starts = (0..cells.len().saturating_sub(needle.len() - 1))
                .filter(|&i| {
                    cells[i..i + needle.len()]
                        .iter()
                        .map(|c| c.1)
                        .eq(needle.iter().copied())
                })
                .map(|i| cells[i].0);
            let here = self.col;
            let hit = if newer {
                starts.filter(|c| !first || *c > here).min()
            } else {
                starts.filter(|c| !first || *c < here).max()
            };
            if let Some(col) = hit {
                (self.line, self.col) = (line, col);
                self.reveal(p);
                return true;
            }
            first = false;
            line += if newer { 1 } else { -1 };
        }
        false
    }
}

fn text_end(p: &Pane, line: i32) -> usize {
    p.line_text(line)
        .iter()
        .rposition(|c| *c != ' ' && *c != '\0')
        .unwrap_or(0)
}

/// The text between two cells, both inclusive, as it would be typed.
pub fn text(p: &Pane, a: (i32, usize), b: (i32, usize)) -> String {
    let mut out = String::new();
    for line in a.0..=b.0 {
        let cells = p.line_text(line);
        let from = if line == a.0 { a.1 } else { 0 };
        let to = if line == b.0 {
            (b.1 + 1).min(cells.len())
        } else {
            cells.len()
        };
        let part: String = cells
            .get(from..to)
            .unwrap_or(&[])
            .iter()
            .filter(|c| **c != '\0')
            .collect();
        let wraps = p.line_wraps(line) && line != b.0;
        out.push_str(if wraps { &part } else { part.trim_end() });
        if line != b.0 && !wraps {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> Pane {
        let mut p = Pane::new(20, 5, 100);
        for i in 0..30 {
            p.feed(format!("line {i} Alpha\r\n").as_bytes());
        }
        p.feed(b"0123456789012345678901234wrapped\r\n\xe6\x97\xa5\xe6\x9c\xac end");
        p
    }

    #[test]
    fn fr_07_selection_copies_lines_and_joins_wrapped_text() {
        let mut p = pane();
        let mut c = Copy {
            line: 1,
            col: 5,
            ..Copy::default()
        };
        assert_eq!(c.key(&mut p, Key::Char('v')), Outcome::Stay);
        c.key(&mut p, Key::Char('j'));
        c.key(&mut p, Key::Char('j'));
        c.key(&mut p, Key::Char('$'));
        assert_eq!(
            c.key(&mut p, Key::Char('y')),
            Outcome::Yank("29 Alpha\n0123456789012345678901234wrapped".into())
        );
        let mut c = Copy {
            line: 4,
            col: 0,
            ..Copy::default()
        };
        c.key(&mut p, Key::Char(' '));
        c.key(&mut p, Key::Char('$'));
        assert_eq!(c.key(&mut p, Key::Enter), Outcome::Yank("日本 end".into()));
    }

    #[test]
    fn fr_07_selection_works_backwards_and_nothing_is_copied_without_one() {
        let mut p = pane();
        let mut c = Copy {
            line: 1,
            col: 3,
            ..Copy::default()
        };
        assert_eq!(c.key(&mut p, Key::Char('y')), Outcome::Stay);
        c.key(&mut p, Key::Char('v'));
        c.key(&mut p, Key::Char('k'));
        c.key(&mut p, Key::Char('0'));
        assert_eq!(
            c.key(&mut p, Key::Char('y')),
            Outcome::Yank("line 28 Alpha\nline".into())
        );
    }

    #[test]
    fn fr_06_search_finds_older_and_newer_matches_and_scrolls_to_them() {
        let mut p = pane();
        let mut c = Copy::start(&p);
        c.query = "line 1".into();
        assert!(c.search(&mut p, false));
        let first = c.line;
        assert_eq!(
            p.line_text(first)
                .iter()
                .collect::<String>()
                .trim_end_matches(['\0', ' ']),
            "line 19 Alpha"
        );
        assert!(p.offset() > 0);
        assert!(c.search(&mut p, false));
        assert_eq!(c.line, first - 1);
        assert!(c.search(&mut p, true));
        assert_eq!(c.line, first);
        c.query = "ALPHA".into();
        assert!(!c.search(&mut p, false));
        c.query = "alpha".into();
        assert!(c.search(&mut p, false));
        c.query = "nowhere".into();
        assert!(!c.search(&mut p, false));
        c.query.clear();
        assert!(!c.search(&mut p, true));
    }

    #[test]
    fn fr_07_cursor_stays_inside_the_scrollback() {
        let mut p = pane();
        let mut c = Copy::start(&p);
        c.key(&mut p, Key::Char('g'));
        assert_eq!((c.line, c.col), (-(p.history() as i32), 0));
        assert_eq!(p.offset(), p.history());
        c.key(&mut p, Key::Char('k'));
        c.key(&mut p, Key::Char('h'));
        assert_eq!((c.line, c.col), (-(p.history() as i32), 0));
        c.key(&mut p, Key::Char('G'));
        assert_eq!((c.line, p.offset()), (4, 0));
        for _ in 0..50 {
            c.key(&mut p, Key::Char('l'));
        }
        assert_eq!(c.col, 19);
        assert_eq!(c.key(&mut p, Key::Esc), Outcome::Exit);
    }
}
