//! Terminal state for one pane, and the policy for what a pane's output may do.

#![forbid(unsafe_code)]

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{
    Color as AColor, CursorShape, NamedColor, Processor, Rgb as ARgb,
};
use muster_proto::{Cell, Color, Rgb, Shape, attr, mode};
use std::sync::mpsc;
use std::time::Instant;

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MAX_REPLY: usize = 64;
const MAX_REPLIES_PER_FEED: usize = 4096;
const MAX_OSC: usize = 4096;
const MAX_TITLE: usize = 64;
const MAX_COPY: usize = 100_000;
/// A clipboard string in base64, with room for its header.
const MAX_COPY_OSC: usize = MAX_COPY / 3 * 4 + 64;
const SYNC_WAIT: std::time::Duration = std::time::Duration::from_millis(150);
const SYNC_ON: u64 = u64::from_be_bytes(*b"\x1b[?2026h");
const SYNC_OFF: u64 = u64::from_be_bytes(*b"\x1b[?2026l");
const MAX_LINK: usize = 2048;
/// The terminal-state crate indexes past the end of a one-column grid when a wide character arrives.
const MIN_COLS: u16 = 2;
const MAX_WRAP: i32 = 32;
const STATUS_PREFIX: &[u8] = b"7717;state=";
const MAX_STATUS: usize = 24;
const STATUS_PER_SECOND: u32 = 20;
const MAX_MARKS: usize = 8;

/// Cuts off operating-system-command strings that grow past `MAX_OSC`; the parser keeps them whole in memory.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Guard {
    #[default]
    Ground,
    Esc,
    Osc(usize),
    OscEsc(usize),
    Drop,
    DropEsc,
}

/// What a Claude Code session says it is doing (FR-10). Only these values exist (SR-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Unknown,
    Working,
    Blocked,
    Done,
}

impl Status {
    fn parse(body: &[u8]) -> Option<Status> {
        match body.strip_prefix(STATUS_PREFIX)? {
            b"working" => Some(Status::Working),
            b"blocked" => Some(Status::Blocked),
            b"done" => Some(Status::Done),
            b"unknown" => Some(Status::Unknown),
            _ => None,
        }
    }
}

impl Guard {
    /// `osc` collects the start of the current string so a status report can be read from it.
    fn filter(
        &mut self,
        input: &[u8],
        out: &mut Vec<u8>,
        osc: &mut Vec<u8>,
        found: &mut Option<Status>,
        completed: &mut bool,
    ) {
        for &b in input {
            match (*self, b) {
                (Guard::Esc | Guard::OscEsc(_) | Guard::DropEsc, b']') => osc.clear(),
                (Guard::Osc(_), 0x07) | (Guard::OscEsc(_), b'\\') => {
                    *completed |= osc == b"7717;complete";
                    if let Some(s) = Status::parse(osc) {
                        *found = Some(s);
                    }
                    osc.clear();
                }
                (Guard::Osc(_), _) if b >= 0x20 && osc.len() < MAX_STATUS => osc.push(b),
                (Guard::Osc(_), 0x1b) => {}
                (Guard::Osc(_), _) => osc.resize(MAX_STATUS + 1, 0),
                _ => {}
            }
            let limit = if osc.starts_with(b"52;") {
                MAX_COPY_OSC
            } else {
                MAX_OSC
            };
            let (next, keep) = match (*self, b) {
                (Guard::Ground, 0x1b) => (Guard::Esc, true),
                (Guard::Ground, _) => (Guard::Ground, true),
                (Guard::Esc | Guard::OscEsc(_) | Guard::DropEsc, 0x1b) => (Guard::Esc, true),
                (Guard::Esc, b']') => (Guard::Osc(0), true),
                (Guard::Esc, _) => (Guard::Ground, true),
                (Guard::Osc(_), 0x07 | 0x18 | 0x1a) => (Guard::Ground, true),
                (Guard::Osc(n), 0x1b) => (Guard::OscEsc(n), true),
                (Guard::Osc(n), _) if n >= limit => {
                    out.push(0x18);
                    (Guard::Drop, false)
                }
                (Guard::Osc(n), _) => (Guard::Osc(n + 1), true),
                (Guard::OscEsc(_), b']') => (Guard::Osc(0), true),
                (Guard::OscEsc(_), _) => (Guard::Ground, true),
                (Guard::Drop, 0x07 | 0x18 | 0x1a) => (Guard::Ground, false),
                (Guard::Drop, 0x1b) => (Guard::DropEsc, false),
                (Guard::Drop, _) => (Guard::Drop, false),
                (Guard::DropEsc, b'\\') => (Guard::Ground, false),
                (Guard::DropEsc, _) => {
                    out.push(0x1b);
                    (
                        if b == b']' {
                            Guard::Osc(0)
                        } else {
                            Guard::Ground
                        },
                        true,
                    )
                }
            };
            *self = next;
            if keep {
                out.push(b);
            }
        }
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

struct Listener(mpsc::Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, e: Event) {
        let _ = self.0.send(e);
    }
}

/// Colours the outer terminal reported, used to answer colour queries (TR-14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub fg: Rgb,
    pub bg: Rgb,
}

impl Default for Palette {
    fn default() -> Self {
        Palette {
            fg: Rgb(0xd0, 0xd0, 0xd0),
            bg: Rgb(0x10, 0x10, 0x10),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<Vec<Cell>>,
    pub cursor: (u16, u16),
    pub shape: Shape,
    pub modes: u32,
    pub kitty: u8,
}

pub struct Pane {
    term: Term<Listener>,
    parser: Processor,
    events: mpsc::Receiver<Event>,
    guard: Guard,
    osc: Vec<u8>,
    status_window: Option<Instant>,
    status_count: u32,
    /// The last bytes seen, to spot where a synchronized frame opens and closes.
    recent: u64,
    sync_until: Option<Instant>,
    /// The screen as it was when the frame opened; shown until it closes.
    held: Option<Snapshot>,
    scrollback: usize,
    kitty: bool,
    pub palette: Palette,
    pub notes: Notes,
}

/// Things a pane asked for since the server last looked.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Notes {
    pub title: Option<String>,
    /// Text the pane wants on the clipboard (OSC 52 write).
    pub copy: Option<String>,
    pub bell: bool,
    pub completed: bool,
    pub status: Option<Status>,
}

/// Characters that draw nothing or reorder the text around them, so a label cannot read as something else.
fn unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// Makes pane-chosen text safe to show (SR-10).
pub fn clean_label(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !unseen(*c))
        .take(MAX_TITLE)
        .collect()
}

/// A reply is forwarded only if it is a short CSI report made of digits (SR-9).
fn safe_reply(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 3 || b.len() > MAX_REPLY || !b.starts_with(b"\x1b[") {
        return false;
    }
    let (params, last) = b[2..].split_at(b.len() - 3);
    params
        .iter()
        .all(|c| c.is_ascii_digit() || b";?>$".contains(c))
        && b"cRnuy".contains(&last[0])
}

fn color(c: AColor) -> (Color, bool) {
    match c {
        AColor::Spec(ARgb { r, g, b }) => (Color::Rgb(Rgb(r, g, b)), false),
        AColor::Indexed(i) => (Color::Indexed(i), false),
        AColor::Named(n) => {
            let i = n as usize;
            let dim0 = NamedColor::DimBlack as usize;
            if i < 16 {
                (Color::Indexed(i as u8), false)
            } else if (dim0..dim0 + 8).contains(&i) {
                (Color::Indexed((i - dim0) as u8), true)
            } else {
                (Color::Default, n == NamedColor::DimForeground)
            }
        }
    }
}

impl Pane {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let (tx, events) = mpsc::channel();
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        let size = Size {
            cols: cols.max(MIN_COLS) as usize,
            rows: rows.max(1) as usize,
        };
        Pane {
            term: Term::new(config, &size, Listener(tx)),
            parser: Processor::new(),
            events,
            guard: Guard::default(),
            osc: Vec::new(),
            status_window: None,
            status_count: 0,
            recent: 0,
            sync_until: None,
            held: None,
            scrollback,
            kitty: false,
            palette: Palette::default(),
            notes: Notes::default(),
        }
    }

    /// Parses pane output and returns the bytes to send back to the pane.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut clean = Vec::with_capacity(bytes.len());
        let mut status = None;
        let mut completed = false;
        self.guard.filter(
            bytes,
            &mut clean,
            &mut self.osc,
            &mut status,
            &mut completed,
        );
        if status.is_some() || completed {
            let now = Instant::now();
            if self
                .status_window
                .is_none_or(|w| now.duration_since(w).as_secs() >= 1)
            {
                self.status_window = Some(now);
                self.status_count = 0;
            }
            self.status_count += 1;
            if self.status_count <= STATUS_PER_SECOND {
                self.notes.status = status.or(self.notes.status);
                self.notes.completed |= completed;
            }
        }
        if self.sync_until.is_some_and(|d| d <= Instant::now()) {
            self.end_sync();
        }
        let mut rest = clean.as_slice();
        while !rest.is_empty() {
            let ascii = rest
                .iter()
                .position(|b| !b.is_ascii())
                .unwrap_or(rest.len());
            // A mark joins the cell beside the cursor, so each non-ASCII character is parsed
            // alone and that cell is checked before anything can move the cursor away.
            let (n, edge) = if ascii > 0 {
                self.frame_edge(&rest[..ascii])
            } else {
                self.recent = 0;
                let n = 1 + rest[1..]
                    .iter()
                    .take(3)
                    .take_while(|b| (0x80..0xc0).contains(*b))
                    .count();
                (n, None)
            };
            self.parser.advance(&mut self.term, &rest[..n]);
            // The parser must never hold bytes back: held bytes are replayed in one piece,
            // past the check below. The frame is kept by `held` instead.
            if self.parser.sync_timeout().sync_timeout().is_some() {
                self.parser.stop_sync(&mut self.term);
            }
            if ascii == 0 {
                self.trim_marks_at_cursor();
            }
            match edge {
                Some(true) if self.sync_until.is_none() => {
                    self.held = Some(self.live());
                    self.sync_until = Some(Instant::now() + SYNC_WAIT);
                }
                Some(false) => (self.held, self.sync_until) = (None, None),
                _ => {}
            }
            rest = &rest[n..];
        }
        self.drain()
    }

    /// How many of these bytes to parse next, and whether a frame opens or closes right after.
    fn frame_edge(&mut self, ascii: &[u8]) -> (usize, Option<bool>) {
        for (i, b) in ascii.iter().enumerate() {
            self.recent = self.recent << 8 | *b as u64;
            match self.recent {
                SYNC_ON => return (i + 1, Some(true)),
                SYNC_OFF => return (i + 1, Some(false)),
                _ => {}
            }
        }
        (ascii.len(), None)
    }

    fn trim_cell(&mut self, line: Line, col: usize) {
        let cell = &mut self.term.grid_mut()[line][Column(col)];
        if cell.zerowidth().is_some_and(|z| z.len() > MAX_MARKS) {
            cell.extra = None;
        }
    }

    // The parser puts no limit on combining marks per cell, so a pane could grow one cell without end.
    fn trim_marks_at_cursor(&mut self) {
        let p = self.term.grid().cursor.point;
        let last = self.term.columns() - 1;
        for back in 0..3 {
            self.trim_cell(p.line, p.column.0.min(last).saturating_sub(back));
        }
    }

    fn drain(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            let reply = match e {
                Event::PtyWrite(s) => s,
                Event::Title(t) => {
                    self.notes.title = Some(clean_label(&t));
                    continue;
                }
                Event::ResetTitle => {
                    self.notes.title = Some(String::new());
                    continue;
                }
                Event::ClipboardStore(_, text) => {
                    if text.len() <= MAX_COPY {
                        self.notes.copy = Some(text);
                    }
                    continue;
                }
                Event::Bell => {
                    self.notes.bell = true;
                    continue;
                }
                Event::ColorRequest(i, format) => {
                    let Rgb(r, g, b) = if i == NamedColor::Foreground as usize {
                        self.palette.fg
                    } else if i == NamedColor::Background as usize {
                        self.palette.bg
                    } else {
                        continue;
                    };
                    let s = format(ARgb { r, g, b });
                    if out.len() < MAX_REPLIES_PER_FEED && s.len() <= MAX_REPLY {
                        out.extend_from_slice(s.as_bytes());
                    }
                    continue;
                }
                _ => continue,
            };
            if out.len() < MAX_REPLIES_PER_FEED && safe_reply(&reply) {
                out.extend_from_slice(reply.as_bytes());
            }
        }
        out
    }

    /// When an unfinished synchronized frame must be shown anyway (TR-23).
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.sync_until
    }

    pub fn end_sync(&mut self) {
        (self.held, self.sync_until) = (None, None);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(Size {
            cols: cols.max(MIN_COLS) as usize,
            rows: rows.max(1) as usize,
        });
        self.held = None;
    }

    pub fn limit_history(&mut self, lines: usize, bytes: usize) {
        // Reserve headroom for row metadata and cells with extra attributes.
        let row = 64 + self.size().0 as usize * 32;
        let limit = lines.min(bytes / row);
        if limit != self.scrollback {
            self.scrollback = limit;
            self.term.set_options(Config {
                scrolling_history: limit,
                kitty_keyboard: self.kitty,
                ..Config::default()
            });
        }
    }

    /// Tells the pane whether the outer terminal has the kitty keyboard protocol.
    pub fn set_kitty(&mut self, on: bool) {
        if self.kitty != on {
            self.kitty = on;
            self.term.set_options(Config {
                scrolling_history: self.scrollback,
                kitty_keyboard: on,
                ..Config::default()
            });
        }
    }

    /// Prepares pasted text for the pane (SR-12).
    pub fn paste(&self, data: &[u8]) -> Vec<u8> {
        if !self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            return data.to_vec();
        }
        let mut out = Vec::with_capacity(data.len() + 12);
        out.extend_from_slice(PASTE_START);
        let mut rest = data;
        while let Some(i) = rest.windows(PASTE_END.len()).position(|w| w == PASTE_END) {
            out.extend_from_slice(&rest[..i]);
            rest = &rest[i + PASTE_END.len()..];
        }
        out.extend_from_slice(rest);
        // Removing one marker can join two halves into a new one; ESC never survives.
        let body = out.split_off(PASTE_START.len());
        out.extend(body.into_iter().filter(|&b| b != 0x1b));
        out.extend_from_slice(PASTE_END);
        out
    }

    /// Scrolls the view; positive is towards older output.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// How many lines the view is scrolled back.
    pub fn offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn history(&self) -> usize {
        self.term.history_size()
    }

    pub fn size(&self) -> (u16, u16) {
        (self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    /// Cells of one line by column; 0 is the top of the live screen, negative is scrollback.
    /// The second half of a wide character is `'\0'`.
    pub fn line_text(&self, line: i32) -> Vec<char> {
        if line < self.term.topmost_line().0 || line > self.term.bottommost_line().0 {
            return Vec::new();
        }
        let row = &self.term.grid()[Line(line)];
        (0..self.term.columns())
            .map(|c| &row[Column(c)])
            .map(|c| {
                if c.flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    '\0'
                } else if c.c.is_control() {
                    ' '
                } else {
                    c.c
                }
            })
            .collect()
    }

    /// The web link at a cell: one a program attached to the text, or an http(s) address printed there.
    pub fn link_at(&self, line: i32, col: usize) -> Option<String> {
        if line < self.term.topmost_line().0
            || line > self.term.bottommost_line().0
            || col >= self.term.columns()
        {
            return None;
        }
        let url = match self.term.grid()[Line(line)][Column(col)].hyperlink() {
            Some(link) => link.uri().to_string(),
            None => {
                // A long address wraps over several rows; read the whole wrapped line.
                let (mut first, mut last) = (line, line);
                while first > line - MAX_WRAP && self.line_wraps(first - 1) {
                    first -= 1;
                }
                while last < line + MAX_WRAP && self.line_wraps(last) {
                    last += 1;
                }
                let cells: Vec<char> = (first..=last).flat_map(|l| self.line_text(l)).collect();
                let col = (line - first) as usize * self.term.columns() + col;
                let stop = |c: &char| c.is_whitespace() || "\"<>'`\0".contains(*c);
                if cells.get(col).is_none_or(stop) {
                    return None;
                }
                let start = cells[..col].iter().rposition(stop).map_or(0, |i| i + 1);
                let end = cells[col..]
                    .iter()
                    .position(stop)
                    .map_or(cells.len(), |i| col + i);
                let word: String = cells[start..end].iter().collect();
                let from = word.find("https://").or_else(|| word.find("http://"))?;
                word[from..]
                    .trim_end_matches(['.', ',', ')', ']', ';', ':', '!', '?'])
                    .to_string()
            }
        };
        let ok = (url.starts_with("https://") || url.starts_with("http://"))
            && url.len() <= MAX_LINK
            && !url.chars().any(|c| c.is_control() || c.is_whitespace());
        ok.then_some(url)
    }

    /// True when the line continues on the next one without a line break.
    pub fn line_wraps(&self, line: i32) -> bool {
        line >= self.term.topmost_line().0
            && line <= self.term.bottommost_line().0
            && self.term.grid()[Line(line)][Column(self.term.columns() - 1)]
                .flags
                .contains(Flags::WRAPLINE)
    }

    /// The pane's mode bits, as in `muster_proto::mode`, without the cursor bit.
    pub fn modes(&self) -> u32 {
        let m = *self.term.mode();
        let table = [
            (TermMode::APP_CURSOR, mode::APP_CURSOR),
            (TermMode::APP_KEYPAD, mode::APP_KEYPAD),
            (TermMode::MOUSE_REPORT_CLICK, mode::MOUSE_CLICK),
            (TermMode::MOUSE_DRAG, mode::MOUSE_DRAG),
            (TermMode::MOUSE_MOTION, mode::MOUSE_MOTION),
            (TermMode::SGR_MOUSE, mode::MOUSE_SGR),
            (TermMode::FOCUS_IN_OUT, mode::FOCUS),
            (TermMode::ALT_SCREEN, mode::ALT_SCREEN),
        ];
        table
            .iter()
            .filter(|(flag, _)| m.contains(*flag))
            .fold(0, |acc, (_, bit)| acc | bit)
    }

    pub fn snapshot(&self) -> Snapshot {
        match (&self.held, self.sync_until) {
            (Some(held), Some(until)) if Instant::now() < until && self.offset() == 0 => {
                held.clone()
            }
            _ => self.live(),
        }
    }

    fn live(&self) -> Snapshot {
        let cols = self.term.columns();
        let rows = self.term.screen_lines();
        let mut lines = vec![vec![Cell::default(); cols]; rows];
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        for c in content.display_iter {
            let y = c.point.line.0 + offset;
            let x = c.point.column.0;
            if y < 0 || y as usize >= rows || x >= cols {
                continue;
            }
            let f = c.cell.flags;
            let (fg, dim) = color(c.cell.fg);
            let (bg, _) = color(c.cell.bg);
            let mut attrs = 0;
            for (flag, bit) in [
                (Flags::BOLD, attr::BOLD),
                (Flags::DIM, attr::DIM),
                (Flags::ITALIC, attr::ITALIC),
                (Flags::ALL_UNDERLINES, attr::UNDERLINE),
                (Flags::INVERSE, attr::REVERSE),
                (Flags::HIDDEN, attr::HIDDEN),
                (Flags::STRIKEOUT, attr::STRIKE),
                (Flags::WIDE_CHAR, attr::WIDE),
                (
                    Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                    attr::SPACER,
                ),
            ] {
                if f.intersects(flag) {
                    attrs |= bit;
                }
            }
            if dim {
                attrs |= attr::DIM;
            }
            let mut comb = ['\0'; 2];
            if let Some(z) = c.cell.zerowidth() {
                for (slot, m) in comb.iter_mut().zip(z.iter().filter(|m| !m.is_control())) {
                    *slot = *m;
                }
            }
            // The grid keeps a tab character in the cell where a tab landed; cells leave here printable.
            let ch = if c.cell.c.is_control() { ' ' } else { c.cell.c };
            lines[y as usize][x] = Cell {
                ch,
                comb,
                fg,
                bg,
                attrs,
            };
        }
        let m = *self.term.mode();
        let mut modes = self.modes();
        let cur = content.cursor;
        let (cx, cy) = (
            cur.point.column.0.min(cols - 1),
            (cur.point.line.0 + offset).clamp(0, rows as i32 - 1),
        );
        let shape = match cur.shape {
            CursorShape::Underline => Shape::Underline,
            CursorShape::Beam => Shape::Beam,
            _ => Shape::Block,
        };
        if cur.shape != CursorShape::Hidden && offset == 0 {
            modes |= mode::CURSOR_VISIBLE;
        }
        let kitty = if self.kitty {
            ((m.bits() >> 18) & 0x1f) as u8
        } else {
            0
        };
        Snapshot {
            cols: cols as u16,
            rows: rows as u16,
            lines,
            cursor: (cx as u16, cy as u16),
            shape,
            modes,
            kitty,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(p: &Pane) -> String {
        p.snapshot()
            .lines
            .iter()
            .map(|l| {
                l.iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tr_14_fixed_queries_are_answered() {
        let mut p = Pane::new(80, 24, 100);
        assert_eq!(p.feed(b"\x1b[c"), b"\x1b[?6c");
        assert_eq!(p.feed(b"ab\x1b[6n"), b"\x1b[1;3R");
        p.palette = Palette {
            fg: Rgb(1, 2, 3),
            bg: Rgb(0xff, 0, 0x80),
        };
        let r = String::from_utf8(p.feed(b"\x1b]11;?\x07")).unwrap();
        assert!(r.starts_with("\x1b]11;rgb:ffff/0000/8080"), "{r:?}");
    }

    #[test]
    fn sr_09_pane_text_never_comes_back() {
        let mut p = Pane::new(80, 24, 100);
        let attacks: &[&[u8]] = &[
            b"\x1b]0;EVIL;rm -rf\x07\x1b[21t",
            b"\x1b]2;EVIL\x07\x1b[20t",
            b"\x1b]52;c;?\x07",
            b"\x1b]52;c;RVZJTA==\x07\x1b]52;c;?\x07",
            b"\x1bP$qEVIL\x1b\\",
            b"\x1bP+q4556494c\x1b\\",
            b"\x1b[18t\x1b[14t",
            b"\x1b]4;1;?\x07",
            b"\x05",
        ];
        for a in attacks {
            let r = p.feed(a);
            assert!(
                r.is_empty(),
                "{:?} -> {:?}",
                String::from_utf8_lossy(a),
                String::from_utf8_lossy(&r)
            );
        }
    }

    #[test]
    fn sr_09_reply_filter_rejects_text() {
        for ok in [
            "\x1b[?6c",
            "\x1b[12;40R",
            "\x1b[0n",
            "\x1b[?5u",
            "\x1b[?2026;2$y",
            "\x1b[>0;1901;1c",
        ] {
            assert!(safe_reply(ok), "{ok:?}");
        }
        for bad in [
            "",
            "\x1b[",
            "ls\r",
            "\x1b]l;EVIL\x1b\\",
            "\x1b[8;24;80t",
            "\x1b[1;1Rls\r",
            "\x1b[ c",
            &format!("\x1b[{}c", "1".repeat(80)),
        ] {
            assert!(!safe_reply(bad), "{bad:?}");
        }
    }

    #[test]
    fn sr_07_cells_hold_no_control_characters() {
        let mut p = Pane::new(40, 10, 100);
        let mut junk = Vec::new();
        for i in 0u32..4000 {
            junk.push((i.wrapping_mul(2654435761) >> 13) as u8);
        }
        p.feed(&junk);
        p.feed(b"\x1b[2J\x1b[H\x00\x01\x02\x07\x08\x1b\x7f\x9b\xc2\x9b ok");
        for line in p.snapshot().lines {
            for c in line {
                assert!(!c.ch.is_control(), "{:?}", c.ch);
            }
        }
    }

    #[test]
    fn sr_12_paste_end_marker_is_stripped() {
        let mut p = Pane::new(80, 24, 100);
        assert_eq!(p.paste(b"a\x1b[201~b"), b"a\x1b[201~b");
        p.feed(b"\x1b[?2004h");
        assert_eq!(
            p.paste(b"a\x1b[201~rm -rf\r"),
            b"\x1b[200~arm -rf\r\x1b[201~"
        );
        let nested = p.paste(b"x\x1b[20\x1b[201~1~y");
        assert_eq!(nested.windows(6).filter(|w| *w == PASTE_END).count(), 1);
        assert!(nested.ends_with(PASTE_END));
    }

    #[test]
    fn sr_10_titles_are_capped_and_cleaned() {
        let mut p = Pane::new(80, 24, 100);
        p.feed(format!("\x1b]0;a\u{9b}b\tc{}\x07", "x".repeat(500)).as_bytes());
        let t = p.notes.title.clone().unwrap();
        assert_eq!(t.chars().count(), MAX_TITLE);
        assert!(t.starts_with("abcx") && !t.chars().any(char::is_control));
        assert_eq!(clean_label("ok\x1b[31m\r\n\x07"), "ok[31m");
    }

    #[test]
    fn sr_10_titles_lose_direction_overrides_and_zero_width_characters() {
        let mut p = Pane::new(80, 24, 100);
        p.feed("\x1b]0;pay\u{202e}gpj.exe\u{200b}\u{2066}\u{feff} ok\u{e9}\x07".as_bytes());
        assert_eq!(p.notes.title.as_deref(), Some("paygpj.exe ok\u{e9}"));
        assert_eq!(clean_label("\u{200f}\u{61c}\u{ad}\u{2069}"), "");
    }

    #[test]
    fn sr_08_clipboard_write_is_noted_and_capped_read_is_denied() {
        let mut p = Pane::new(80, 24, 100);
        assert!(p.feed(b"\x1b]52;c;aGVsbG8=\x07").is_empty());
        assert_eq!(p.notes.copy.take().as_deref(), Some("hello"));
        assert!(p.feed(b"\x1b]52;c;?\x07").is_empty());
        assert_eq!(p.notes.copy, None);
    }

    #[test]
    fn sr_08_a_copy_up_to_the_cap_is_kept_and_a_larger_one_is_cut_off() {
        let mut p = Pane::new(80, 24, 100);
        p.feed(format!("\x1b]52;c;{}\x07", "YWFh".repeat(33_333)).as_bytes());
        assert_eq!(p.notes.copy.take().map(|t| t.len()), Some(99_999));
        p.feed(format!("\x1b]52;c;{}\x07visible", "YWFh".repeat(50_000)).as_bytes());
        assert_eq!(p.notes.copy, None);
        assert_eq!(text(&p).trim(), "visible");
        p.feed(format!("\x1b]0;52;{}\x07", "A".repeat(50_000)).as_bytes());
        assert!(
            p.notes
                .title
                .as_deref()
                .is_none_or(|t| t.len() <= MAX_TITLE)
        );
    }

    #[test]
    fn fr_06_scrollback_is_capped_and_readable() {
        let mut p = Pane::new(20, 4, 50);
        for i in 0..100_000 {
            p.feed(format!("line{i}\r\n").as_bytes());
        }
        assert_eq!(p.history(), 50);
        assert_eq!(
            p.line_text(-50).iter().collect::<String>().trim(),
            "line99947"
        );
        assert!(p.line_text(-51).is_empty());
        p.scroll(10);
        assert_eq!(p.offset(), 10);
        assert_eq!(text(&p).lines().next().unwrap(), "line99987");
        assert_eq!(p.snapshot().modes & mode::CURSOR_VISIBLE, 0);
        p.scroll(1000);
        assert_eq!(p.offset(), 50);
        p.scroll_bottom();
        assert_eq!(p.offset(), 0);
    }

    #[test]
    fn tr_18_sr_11_links_are_found_and_only_web_links_count() {
        let mut p = Pane::new(60, 6, 10);
        p.feed(b"see https://example.com/a?b=1), ok\r\n\x1b]8;;https://hidden.example/x\x07click here\x1b]8;;\x07 \x1b]8;;file:///etc/passwd\x07local\x1b]8;;\x07\r\njavascript:alert(1) ftp://x.y http://plain.test.");
        assert_eq!(
            p.link_at(0, 10).as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(
            p.link_at(0, 4).as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(p.link_at(0, 1), None);
        assert_eq!(p.link_at(0, 31), None);
        assert_eq!(p.link_at(1, 3).as_deref(), Some("https://hidden.example/x"));
        assert_eq!(p.link_at(1, 12), None);
        assert_eq!(p.link_at(2, 3), None);
        assert_eq!(p.link_at(2, 22), None);
        assert_eq!(p.link_at(2, 35).as_deref(), Some("http://plain.test"));
        assert_eq!(p.link_at(99, 0), None);
        let mut w = Pane::new(20, 6, 10);
        w.feed(b"x https://example.com/a/very/long/path/that/wraps.html y");
        for (line, col) in [(0, 5), (1, 3), (2, 10)] {
            assert_eq!(
                w.link_at(line, col).as_deref(),
                Some("https://example.com/a/very/long/path/that/wraps.html"),
                "{line},{col}"
            );
        }
        assert_eq!(w.link_at(0, 0), None);
        assert_eq!(p.link_at(0, 999), None);
    }

    #[test]
    fn sr_07_a_tab_does_not_leave_a_control_character_in_a_cell() {
        let mut p = Pane::new(40, 4, 10);
        p.feed(b"a\tb\x1b[3;1H\t\t|");
        let snap = p.snapshot();
        assert!(snap.lines.iter().flatten().all(|c| !c.ch.is_control() && c.comb.iter().all(|m| *m == '\0' || !m.is_control())));
        assert_eq!(
            (
                snap.lines[0][0].ch,
                snap.lines[0][1].ch,
                snap.lines[0][8].ch,
                snap.lines[2][16].ch
            ),
            ('a', ' ', 'b', '|')
        );
    }

    #[test]
    fn tr_13_a_one_column_pane_survives_wide_characters() {
        let mut p = Pane::new(1, 1, 10);
        p.feed("\u{65e5}\u{672c}a\u{1f44d}\r\n\u{65e5}".as_bytes());
        p.resize(1, 3);
        p.feed("\u{65e5}\u{672c}".as_bytes());
        assert_eq!(p.size().0, MIN_COLS);
        p.snapshot();
    }

    #[test]
    fn tr_09_resize_reflows() {
        let mut p = Pane::new(20, 5, 100);
        p.feed("A".repeat(30).as_bytes());
        p.resize(40, 5);
        assert_eq!(text(&p).lines().next().unwrap(), "A".repeat(30));
    }

    #[test]
    fn tr_06_wide_and_combining_cells() {
        let mut p = Pane::new(20, 3, 100);
        p.feed("日e\u{301}x".as_bytes());
        let l = &p.snapshot().lines[0];
        assert_eq!(
            (l[0].ch, l[0].attrs & attr::WIDE, l[1].attrs & attr::SPACER),
            ('日', attr::WIDE, attr::SPACER)
        );
        assert_eq!((l[2].ch, l[2].comb[0], l[3].ch), ('e', '\u{301}', 'x'));
    }

    #[test]
    fn tr_07_kitty_flags_only_when_outer_terminal_has_them() {
        let mut p = Pane::new(20, 3, 100);
        assert!(p.feed(b"\x1b[?u").is_empty());
        p.feed(b"\x1b[>5u");
        assert_eq!(p.snapshot().kitty, 0);
        p.set_kitty(true);
        assert_eq!(p.feed(b"\x1b[?u"), b"\x1b[?0u");
        p.feed(b"\x1b[>5u");
        assert_eq!(p.snapshot().kitty, 5);
    }

    #[test]
    fn tr_23_open_frame_has_a_deadline() {
        let mut p = Pane::new(20, 3, 100);
        p.feed(b"before\x1b[?2026hhidden");
        assert!(p.sync_deadline().is_some());
        assert_eq!(text(&p).trim(), "before");
        p.end_sync();
        assert_eq!(text(&p).trim(), "beforehidden");
        assert!(p.sync_deadline().is_none());
    }

    #[test]
    fn tr_23_a_frame_is_hidden_until_it_closes_even_when_split_across_reads() {
        let mut p = Pane::new(20, 3, 100);
        p.feed(b"one\x1b[?20");
        p.feed(b"26h two");
        assert_eq!(text(&p).trim(), "one");
        let first = p.sync_deadline();
        p.feed(b"\x1b[?2026h three");
        assert_eq!(
            p.sync_deadline(),
            first,
            "a second opening must not push the deadline"
        );
        p.feed(b"\x1b[?2026");
        assert_eq!(text(&p).trim(), "one");
        p.feed(b"l");
        assert_eq!(text(&p).trim(), "one two three");
        assert!(p.sync_deadline().is_none());

        p.feed(b"\x1b[?2026h four");
        std::thread::sleep(SYNC_WAIT + std::time::Duration::from_millis(20));
        assert_eq!(text(&p).trim(), "one two three four");
        p.feed(b"!");
        assert!(p.sync_deadline().is_none());
    }

    #[test]
    #[ignore = "timing; run with --release --ignored --nocapture"]
    fn nfr_4_frames_stay_cheap_with_a_full_scrollback() {
        let mut p = Pane::new(230, 60, 4000);
        for i in 0..6000 {
            p.feed(format!("line {i}\r\n").as_bytes());
        }
        let rule = "─".repeat(220);
        let frame =
            format!("\x1b[?2026h\x1b[55;1H{rule}\r\n> typed text\x1b[K\r\n{rule}\x1b[?2026l");
        let start = Instant::now();
        for _ in 0..2000 {
            p.feed(frame.as_bytes());
            p.snapshot();
        }
        let each = start.elapsed() / 2000;
        println!("one frame with snapshot: {each:?}");
        assert!(each < std::time::Duration::from_millis(1), "{each:?}");
    }

    fn max_marks(p: &Pane) -> usize {
        let mut most = 0;
        for line in p.term.topmost_line().0..=p.term.bottommost_line().0 {
            for col in 0..p.term.columns() {
                most = most.max(
                    p.term.grid()[Line(line)][Column(col)]
                        .zerowidth()
                        .map_or(0, <[char]>::len),
                );
            }
        }
        most
    }

    #[test]
    fn sr_14_combining_marks_per_cell_are_capped() {
        let marks = "\u{301}".repeat(5000);
        let mut p = Pane::new(20, 4, 50);
        p.feed(format!("a{marks}b{marks}\r\n日{marks}").as_bytes());
        for chunk in format!("c{marks}").as_bytes().chunks(3) {
            p.feed(chunk);
        }
        p.feed(format!("\x1b[?2026hd{marks}\r\n\r\n\r\n\r\n\r\ne{marks}\x1b[?2026l").as_bytes());
        p.feed(format!("\x1b[?2026hf{marks}").as_bytes());
        p.end_sync();
        assert!(max_marks(&p) <= MAX_MARKS + 1, "{}", max_marks(&p));
        p.feed("e\u{301}".as_bytes());
        assert_eq!(
            p.snapshot()
                .lines
                .iter()
                .flatten()
                .filter(|c| c.comb[0] == '\u{301}')
                .count(),
            3,
            "the two piles still on screen keep a few marks each, and the new cell has its one"
        );
    }

    #[test]
    fn sr_14_marks_cannot_pile_up_by_moving_the_cursor_between_them() {
        let mut p = Pane::new(120, 4, 50);
        p.feed(b"A");
        let step = "\x1b[2G\u{301}\x1b[100G        ";
        for _ in 0..3000 {
            p.feed(step.as_bytes());
        }
        p.feed(step.repeat(3000).as_bytes());
        for chunk in step.repeat(500).as_bytes().chunks(7) {
            p.feed(chunk);
        }
        assert!(max_marks(&p) <= MAX_MARKS + 1, "{}", max_marks(&p));
        let mut w = Pane::new(120, 4, 50);
        w.feed("\u{65e5}".as_bytes());
        w.feed("\x1b[3G\u{301}\x1b[50G".repeat(2000).as_bytes());
        assert!(max_marks(&w) <= MAX_MARKS + 1, "{}", max_marks(&w));
    }

    #[test]
    fn sr_14_endless_osc_is_cut_off() {
        let mut out = Vec::new();
        let mut g = Guard::default();
        g.filter(b"\x1b]0;", &mut out, &mut Vec::new(), &mut None, &mut false);
        for _ in 0..1000 {
            g.filter(
                &[b'A'; 1000],
                &mut out,
                &mut Vec::new(),
                &mut None,
                &mut false,
            );
        }
        assert!(out.len() <= MAX_OSC + 8, "{}", out.len());
        g.filter(
            b"tail\x07ok\x1b]2;short\x1b\\done",
            &mut out,
            &mut Vec::new(),
            &mut None,
            &mut false,
        );
        assert!(out.ends_with(b"\x18ok\x1b]2;short\x1b\\done"));

        let mut p = Pane::new(40, 4, 50);
        p.feed(b"\x1b]0;");
        p.feed(&vec![b'B'; 100_000]);
        p.feed(b"\x07visible");
        assert_eq!(text(&p).trim(), "visible");
    }

    #[test]
    fn fr_13_status_sequence_sets_the_state() {
        let mut p = Pane::new(40, 4, 50);
        for (text, want) in [
            ("working", Status::Working),
            ("blocked", Status::Blocked),
            ("done", Status::Done),
            ("unknown", Status::Unknown),
        ] {
            assert!(
                p.feed(format!("a\x1b]7717;state={text}\x07b").as_bytes())
                    .is_empty()
            );
            assert_eq!(p.notes.status.take(), Some(want));
        }
        p.feed(b"\x1b]7717;state=blo");
        p.feed(b"cked\x1b\\");
        assert_eq!(p.notes.status.take(), Some(Status::Blocked));
        assert_eq!(text(&p).trim(), "abababab");
    }

    #[test]
    fn sr_05_sr_13_status_takes_only_listed_values_and_does_nothing_else() {
        let mut p = Pane::new(40, 4, 50);
        let bad: &[&[u8]] = &[
            b"\x1b]7717;state=root\x07",
            b"\x1b]7717;state=working;rm -rf\x07",
            b"\x1b]7717;state=WORKING\x07",
            b"\x1b]7717;state=\x07",
            b"\x1b]7717;run=ls\x07",
            b"\x1b]7718;state=done\x07",
            b"\x1b]7717;state=done\x00\x07",
            b"7717;state=done\x07",
            b"\x1b]0;x\x1b]7717;state=don\x1b]e\x07",
            b"\x1b]7717;state=workingAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\x07",
        ];
        for b in bad {
            let reply = p.feed(b);
            assert!(
                reply.is_empty() && p.notes.status.is_none(),
                "{:?}",
                String::from_utf8_lossy(b)
            );
            assert!(p.notes.copy.is_none());
        }
    }

    #[test]
    fn sr_05_status_flood_is_rate_limited() {
        let mut p = Pane::new(40, 4, 50);
        for _ in 0..STATUS_PER_SECOND {
            p.feed(b"\x1b]7717;state=working\x07");
        }
        assert_eq!(p.notes.status.take(), Some(Status::Working));
        for _ in 0..10_000 {
            p.feed(b"\x1b]7717;state=blocked\x07");
        }
        assert_eq!(p.notes.status, None);
    }

    #[test]
    fn sr_14_c1_osc_introducer_is_not_an_osc() {
        let mut p = Pane::new(40, 4, 50);
        p.parser.advance(&mut p.term, "\u{9d}0;EVIL\x07".as_bytes());
        p.parser.advance(&mut p.term, b"\x9d0;EVIL\x07");
        assert!(!p.events.try_iter().any(|e| matches!(e, Event::Title(_))));
    }

    #[test]
    fn nfr_06_history_shrinks_on_budget_and_width_changes() {
        let mut p = Pane::new(120, 12, 100_000);
        p.limit_history(100_000, 1 << 20);
        for _ in 0..100 {
            p.feed("界a\r\n".repeat(1000).as_bytes());
        }
        assert_eq!(p.history(), (1 << 20) / (64 + 120 * 32));
        p.resize(240, 12);
        p.limit_history(100_000, 1 << 20);
        p.set_kitty(true);
        p.feed(&b"abc\r\n".repeat(500));
        assert_eq!(p.history(), (1 << 20) / (64 + 240 * 32));
        p.limit_history(4, 1 << 20);
        assert_eq!(p.history(), 4);
    }

    #[test]
    fn sr_14_random_input_never_panics() {
        let mut p = Pane::new(80, 24, 50);
        let mut s = 0x9e3779b97f4a7c15u64;
        let pieces: &[&[u8]] = &[
            b"\x1b[",
            b"\x1b]",
            b"\x1bP",
            b";",
            b"?",
            b"h",
            b"l",
            b"m",
            b"\x07",
            b"\x1b\\",
            b"2026",
            b"1049",
            b"\r\n",
            b"9999",
            "日".as_bytes(),
            b"\x1b[>5u",
            b"r",
            b"H",
            b"J",
            b"t",
        ];
        for round in 0..20000 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let piece = pieces[(s % pieces.len() as u64) as usize];
            let reply = if s & 0x300 == 0 {
                p.feed(&s.to_le_bytes())
            } else {
                p.feed(piece)
            };
            assert!(reply.len() <= MAX_REPLIES_PER_FEED + MAX_REPLY);
            if round % 997 == 0 {
                p.resize((s >> 20) as u16 % 200 + 1, (s >> 40) as u16 % 60 + 1);
                p.snapshot();
            }
        }
        p.end_sync();
        p.snapshot();
    }
}

#[test]
fn ns_21_only_exact_completion_is_recognized() {
    let mut p = Pane::new(40, 8, 0);
    p.feed(b"\x1b]7717;complete;payload\x07");
    assert!(!p.notes.completed);
    p.feed(b"\x1b]7717;state=working\x07\x1b]7717;comp");
    p.feed(b"lete\x07");
    assert!(p.notes.completed);
    assert_eq!(p.notes.status, Some(Status::Working));
}
