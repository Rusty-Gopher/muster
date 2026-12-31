//! Builds the full screen the client draws: sidebar, pane, status bar, overlays.

use crate::layout::Rect;
use crate::state::{PaneRt, State, Ui};
use muster_proto::{Cell, Color, Shape, attr, mode};
use muster_term::Status;

pub struct Screen {
    pub lines: Vec<Vec<Cell>>,
    pub cursor: (u16, u16),
    pub shape: Shape,
    pub modes: u32,
    pub kitty: u8,
}

fn put(line: &mut [Cell], x: usize, text: &str, fg: Color, bg: Color, attrs: u16) -> usize {
    let mut at = x;
    for ch in text.chars().filter(|c| !c.is_control()) {
        let Some(cell) = line.get_mut(at) else { break };
        *cell = Cell {
            ch,
            fg,
            bg,
            attrs,
            ..Cell::default()
        };
        at += 1;
    }
    at
}

fn fill(line: &mut [Cell], from: usize, to: usize, bg: Color) {
    for cell in line.iter_mut().take(to).skip(from) {
        *cell = Cell {
            bg,
            ..Cell::default()
        };
    }
}

fn section(line: &mut [Cell], title: &str, s: &State) {
    let t = s.theme();
    fill(line, 0, line.len(), t.bar_bg);
    let end = put(line, 1, title, t.accent, t.bar_bg, attr::BOLD);
    for cell in line.iter_mut().skip(end + 1) {
        cell.ch = if t.ascii_marks { '-' } else { '─' };
        cell.fg = t.dim;
    }
}

fn overlay(
    lines: &mut [Vec<Cell>],
    x0: usize,
    cols: usize,
    rows: usize,
    title: &str,
    body: &[(String, bool)],
    s: &State,
) {
    let t = s.theme();
    let width = body
        .iter()
        .map(|(l, _)| l.chars().count())
        .max()
        .unwrap_or(0)
        .max(title.chars().count())
        .min(cols.saturating_sub(4))
        + 4;
    let height = (body.len() + 2).min(rows);
    let (left, top) = (
        x0 + cols.saturating_sub(width) / 2,
        rows.saturating_sub(height) / 2,
    );
    for (i, line) in lines.iter_mut().skip(top).take(height).enumerate() {
        fill(line, left, left + width, t.bar_bg);
        match i.checked_sub(1).and_then(|n| body.get(n)) {
            None if i == 0 => {
                put(
                    &mut line[..(left + width - 2).min(x0 + cols)],
                    left + 2,
                    title,
                    t.accent,
                    t.bar_bg,
                    attr::BOLD,
                );
            }
            Some((text, selected)) => {
                let clipped: String = text.chars().take(width - 4).collect();
                let (fg, bg, attrs) = if *selected {
                    fill(line, left + 1, left + width - 1, t.accent);
                    (t.accent_fg, t.accent, attr::BOLD)
                } else {
                    (t.bar_fg, t.bar_bg, 0)
                };
                put(line, left + 2, &clipped, fg, bg, attrs);
            }
            None => {}
        }
    }
}

fn display_mark(ch: char, ascii: bool) -> char {
    match (ascii, ch) {
        (true, '●') => '*',
        (true, '✓') => '+',
        (true, '×') => 'x',
        (true, '·') => '.',
        _ => ch,
    }
}

fn mark(tab: &crate::state::Tab, visible: bool) -> Option<(char, Color)> {
    if tab.dead() {
        return Some(('×', Color::Indexed(9)));
    }
    match tab.status() {
        Status::Unknown if !visible && tab.active() => return Some(('·', Color::Indexed(244))),
        _ => {}
    }
    match tab.status() {
        Status::Unknown => None,
        Status::Working => Some(('●', Color::Indexed(11))),
        Status::Blocked => Some(('!', Color::Indexed(9))),
        Status::Done => Some(('✓', Color::Indexed(10))),
    }
}

/// The site a web address really goes to, and whether it also carries a login name.
pub fn link_host(url: &str) -> (String, bool) {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let (login, host) = match authority.rsplit_once('@') {
        Some((_, h)) => (true, h),
        None => (false, authority),
    };
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    (host.to_lowercase(), login)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabHit {
    Tab(usize),
    New,
    /// An edge marker for tabs that did not fit; it goes to the tab next to it.
    More(usize),
}

pub struct TabItem {
    pub from: usize,
    pub to: usize,
    pub hit: TabHit,
    pub text: String,
}

/// Drawn in the free column after a tab; not the pane border, so the two differ.
const TAB_EDGE: &str = "┃";
const NEW_TAB: &str = "  +  ";
const NEW_TAB_NARROW: &str = " + ";
const TAB_MIN: usize = 12;
const TAB_MAX: usize = 32;
/// How much of the current tab is kept before the name and + button give way.
const TAB_KEEP: usize = 16;
/// Below this many columns the tab row is packed tighter, as on a phone.
const NARROW: usize = 80;

pub fn workspace_tag(name: &str, cols: usize) -> String {
    let most = if cols < NARROW { 12 } else { 20 };
    name.chars()
        .filter(|c| !c.is_control())
        .take(most)
        .collect()
}

/// What the tab row holds and where, so drawing and clicks agree.
pub fn tabbar_items(s: &State) -> Vec<TabItem> {
    let area = s.area();
    let (x0, cols) = (area.x as usize, area.w as usize);
    let Some(ws) = s.workspaces.get(s.ws) else {
        return Vec::new();
    };
    let (pad, min, new_tab) = if cols < NARROW {
        (1, 0, NEW_TAB_NARROW)
    } else {
        (2, TAB_MIN, NEW_TAB)
    };
    let texts: Vec<String> = ws
        .tabs
        .iter()
        .enumerate()
        .map(|(ti, tab)| {
            let state = mark(tab, ti == ws.active).map_or(String::new(), |(ch, _)| {
                format!("{} ", display_mark(ch, s.theme().ascii_marks))
            });
            let prod = match tab.host().map(|h| s.config.host(h)) {
                Some(st) if st.production => "PROD ",
                _ => "",
            };
            let text: String = format!("{state}{} {prod}{}", ti + 1, tab.label())
                .chars()
                .filter(|c| !c.is_control())
                .take(TAB_MAX - 4)
                .collect();
            // Padded on both sides to at least the minimum, so short names still make a target.
            let room = min.saturating_sub(text.chars().count() + 2 * pad);
            let (left, right) = (pad + room / 2, pad + room - room / 2);
            format!("{}{text}{}", " ".repeat(left), " ".repeat(right))
        })
        .collect();
    let name = match x0 {
        0 => workspace_tag(&ws.name, cols).chars().count() + 3,
        _ => 0,
    };
    let width = |t: &String| t.chars().count() + 1;
    let active = ws.active.min(texts.len().saturating_sub(1));
    // The current tab comes first: the name, then the + button, give up their room for it.
    let need = texts.get(active).map_or(0, width).min(TAB_KEEP) + 2;
    let mut keep = new_tab.len() + name;
    if cols < keep + need {
        keep = new_tab.len();
    }
    if cols < keep + need {
        keep = 0;
    }
    let mut room = cols.saturating_sub(keep);
    let scroll = texts.iter().map(width).sum::<usize>() > room;
    if scroll {
        room = room.saturating_sub(2);
    }
    // A tab wider than the row is cut, so the current one, and any PROD mark, always shows.
    let texts: Vec<String> = texts
        .into_iter()
        .map(|t| t.chars().take(room.saturating_sub(1)).collect())
        .collect();
    let start = x0 + usize::from(scroll);
    let mut first = 0;
    while first < active && texts[first..=active].iter().map(width).sum::<usize>() > room {
        first += 1;
    }
    let count = texts.len();
    let mut items = Vec::new();
    if first > 0 {
        items.push(TabItem {
            from: x0,
            to: x0 + 1,
            hit: TabHit::More(first - 1),
            text: "‹".into(),
        });
    }
    let (mut at, mut end) = (start, first);
    for (ti, text) in texts.into_iter().enumerate().skip(first) {
        let to = at + text.chars().count();
        if to + 1 > start + room {
            break;
        }
        items.push(TabItem {
            from: at,
            to,
            hit: TabHit::Tab(ti),
            text,
        });
        (at, end) = (to + 1, ti + 1);
    }
    if end < count {
        items.push(TabItem {
            from: at,
            to: at + 1,
            hit: TabHit::More(end),
            text: "›".into(),
        });
        at += 1;
    }
    if at + new_tab.len() <= x0 + cols {
        items.push(TabItem {
            from: at,
            to: at + new_tab.len(),
            hit: TabHit::New,
            text: new_tab.into(),
        });
    }
    items
}

/// The mark on a pane that is scrolled back, and its first column. A click on it returns to the end.
pub fn scroll_badge(s: &State, p: &PaneRt, r: Rect) -> Option<(usize, String)> {
    let offset = p.term.offset();
    if offset == 0 {
        return None;
    }
    let prod = production_badge(s, p).map_or(0, |b| b.chars().count());
    let (left, right) = (r.x as usize, (r.x + r.w) as usize);
    let right = right.saturating_sub(prod).max(left);
    let text = format!(" ↑ {offset}/{} ", p.term.history());
    let from = right.saturating_sub(text.chars().count()).max(left);
    Some((from, text.chars().take(right - from).collect()))
}

fn production_badge(s: &State, p: &PaneRt) -> Option<String> {
    let host = p.host.as_ref()?;
    if crate::inventory::qualified(host) {
        return None;
    }
    s.config
        .host(host)
        .production
        .then(|| format!(" PROD {host} "))
}

pub fn compose(s: &State) -> Screen {
    let (w, h) = (s.size.0.max(1) as usize, s.size.1.max(1) as usize);
    let area = s.area();
    let (x0, cols, rows) = (area.x as usize, area.w as usize, area.h as usize);
    let t = s.theme();
    let mut lines = vec![vec![Cell::default(); w]; h];
    let mut screen = Screen {
        lines: Vec::new(),
        cursor: (0, 0),
        shape: Shape::Block,
        modes: 0,
        kitty: 0,
    };
    let mouse = if s.config.mouse {
        mode::MOUSE_CLICK | mode::MOUSE_DRAG | mode::MOUSE_SGR
    } else {
        0
    };
    let copying = s.selecting
        || s.ui == Ui::Copy
        || matches!(s.ui, Ui::Prompt(crate::state::Prompt::Search, _));

    if let Some(tab) = s.tab() {
        let (mut panes, borders) = tab.outer_rects(area);
        let focus = panes
            .iter()
            .find(|(id, _)| *id == tab.focus)
            .map(|(_, r)| *r)
            .unwrap_or_default();
        if tab.zoom && tab.floating && focus.x > area.x && focus.y > area.y {
            let (x, y, w, h) = (
                focus.x as usize,
                focus.y as usize,
                focus.w as usize,
                focus.h as usize,
            );
            let edge = "─".repeat(w);
            for (row, left, right) in [(y - 1, "╭", "╮"), (y + h, "╰", "╯")] {
                put(
                    &mut lines[row],
                    x - 1,
                    &format!("{left}{edge}{right}"),
                    t.accent,
                    t.bar_bg,
                    0,
                );
            }
            for row in &mut lines[y..y + h] {
                for col in [x - 1, x + w] {
                    put(row, col, "│", t.accent, t.bar_bg, 0);
                }
            }
            put(
                &mut lines[y - 1],
                x + 1,
                " Floating pane ",
                t.accent,
                t.bar_bg,
                attr::BOLD,
            );
        }
        for b in &borders {
            for i in 0..b.len as usize {
                let (x, y) = if b.upright {
                    (b.x as usize, b.y as usize + i)
                } else {
                    (b.x as usize + i, b.y as usize)
                };
                let beside = if b.upright {
                    focus.contains(x as i32 + 1, y as i32) || focus.contains(x as i32 - 1, y as i32)
                } else {
                    focus.contains(x as i32, y as i32 + 1) || focus.contains(x as i32, y as i32 - 1)
                };
                if let Some(cell) = lines.get_mut(y).and_then(|l| l.get_mut(x)) {
                    *cell = Cell {
                        ch: if b.upright { '│' } else { '─' },
                        fg: if beside { t.accent } else { t.dim },
                        ..Cell::default()
                    };
                }
            }
        }
        for (id, rect) in &mut panes {
            let y = rect.y;
            let Some(host) = tab.reserve_header(*id, rect) else {
                continue;
            };
            let Some(line) = lines.get_mut(y as usize) else {
                continue;
            };
            let start = rect.x as usize;
            let end = (start + usize::from(rect.w)).min(w);
            let Some(header) = line.get_mut(start..end) else {
                continue;
            };
            let (label, fg, bg) = if let Some(m) = s.config.inventory.get(host) {
                let flag = if m.style.production { "PROD " } else { "" };
                let label = format!("{flag}{} {} · {}", m.name, m.machine, m.cluster);
                if m.style.production {
                    (label, Color::Indexed(15), Color::Indexed(1))
                } else {
                    (
                        label,
                        if *id == tab.focus { t.accent } else { t.dim },
                        t.bar_bg,
                    )
                }
            } else {
                (format!("{host} unavailable"), t.waiting, t.bar_bg)
            };
            fill(header, 0, header.len(), bg);
            put(header, 0, &label, fg, bg, attr::BOLD);
        }
        for (id, r) in &panes {
            let Some(p) = tab.pane(*id) else { continue };
            let (rx, ry) = (r.x as usize, r.y as usize);
            let snap = p.term.snapshot();
            for (y, row) in snap.lines.iter().enumerate().take(r.h as usize) {
                for (x, cell) in row.iter().enumerate().take(r.w as usize) {
                    if let Some(slot) = lines.get_mut(ry + y).and_then(|l| l.get_mut(rx + x)) {
                        *slot = *cell;
                    }
                }
            }
            if let Some((from, text)) = scroll_badge(s, p, *r).filter(|_| ry < h) {
                put(&mut lines[ry], from, &text, t.accent_fg, t.accent, 0);
            }
            if let Some(badge) = production_badge(s, p) {
                let at = (rx + r.w as usize)
                    .saturating_sub(badge.chars().count())
                    .max(rx);
                put(
                    &mut lines[ry.min(h - 1)],
                    at,
                    &badge.chars().take(r.w as usize).collect::<String>(),
                    Color::Indexed(15),
                    Color::Indexed(1),
                    attr::BOLD,
                );
            }
            if let (Some(host), true) = (&p.host, p.dead) {
                let row = (ry + r.h as usize - 1).min(h - 1);
                fill(&mut lines[row], rx, rx + r.w as usize, Color::Indexed(1));
                let text: String = format!(" disconnected from {host}: r reconnects, x closes ")
                    .chars()
                    .take(r.w as usize)
                    .collect();
                put(
                    &mut lines[row],
                    rx,
                    &text,
                    Color::Indexed(15),
                    Color::Indexed(1),
                    attr::BOLD,
                );
            }
            if *id != tab.focus {
                continue;
            }
            if s.ui == Ui::Normal && !p.dead {
                screen.cursor = (
                    (rx + snap.cursor.0 as usize).min(w - 1) as u16,
                    (ry + snap.cursor.1 as usize).min(h - 1) as u16,
                );
                screen.shape = snap.shape;
                screen.kitty = snap.kitty;
                screen.modes = snap.modes;
                if snap.modes & (mode::MOUSE_CLICK | mode::MOUSE_DRAG | mode::MOUSE_MOTION) != 0 {
                    screen.modes |= mode::MOUSE_SGR;
                }
            }
            if copying {
                let offset = p.term.offset() as i32;
                if let Some((a, b)) = s.copy.selection() {
                    for y in 0..r.h as usize {
                        let l = y as i32 - offset;
                        for x in 0..r.w as usize {
                            if let Some(cell) = lines
                                .get_mut(ry + y)
                                .and_then(|row| row.get_mut(rx + x))
                                .filter(|_| (l, x) >= a && (l, x) <= b)
                            {
                                cell.attrs ^= attr::REVERSE;
                            }
                        }
                    }
                }
                let y = (s.copy.line + offset).clamp(0, r.h as i32 - 1) as usize;
                // Mark only a still-matching range, without revealing hidden cells.
                if s.copy.anchor.is_none()
                    && !s.copy.query.is_empty()
                    && let Some(row) = lines.get_mut(ry + y)
                {
                    let start = rx + s.copy.col;
                    if let Some(cells) = row.get_mut(start..rx + r.w as usize) {
                        let mut chars = s.copy.query.chars().peekable();
                        for (i, cell) in cells.iter().enumerate() {
                            if cell.ch == '\0' {
                                continue;
                            }
                            if chars.next() != Some(cell.ch) {
                                break;
                            }
                            if chars.peek().is_none() {
                                for c in &mut cells[..=i] {
                                    c.attrs |= attr::UNDERLINE;
                                }
                                break;
                            }
                        }
                    }
                }
                screen.cursor = (
                    (rx + s.copy.col).min(w - 1) as u16,
                    (ry + y).min(h - 1) as u16,
                );
                screen.modes |= mode::CURSOR_VISIBLE;
            }
        }
    }
    screen.modes |= mouse;
    // While a menu is open the pointer is followed without a button held.
    if s.config.mouse && matches!(s.ui, Ui::Menu { .. }) {
        screen.modes |= mode::MOUSE_MOTION;
    }

    if s.tabbar() {
        let active = s.workspaces.get(s.ws).map(|w| w.active);
        let bar = &mut lines[0];
        fill(bar, x0, w, t.bar_bg);
        let mut used = x0;
        let items = tabbar_items(s);
        for (i, item) in items.iter().enumerate() {
            let (fg, bg, attrs) = match item.hit {
                TabHit::New | TabHit::More(_) => (t.accent, t.bar_bg, attr::BOLD),
                TabHit::Tab(ti) => {
                    let style = s
                        .workspaces
                        .get(s.ws)
                        .and_then(|w| w.tabs.get(ti))
                        .and_then(|tab| tab.host())
                        .map(|h| s.config.host(h))
                        .unwrap_or_default();
                    match (Some(ti) == active, style.production) {
                        (true, true) => (Color::Indexed(15), Color::Indexed(1), attr::BOLD),
                        (true, false) => (t.accent_fg, t.accent, attr::BOLD),
                        (false, true) => (Color::Indexed(9), t.bar_bg, 0),
                        (false, false) => {
                            let waiting = s.workspaces[s.ws].tabs[ti].status() == Status::Blocked;
                            (
                                style
                                    .color
                                    .unwrap_or(if waiting { t.waiting } else { t.dim }),
                                t.bar_bg,
                                0,
                            )
                        }
                    }
                }
            };
            put(bar, item.from, &item.text, fg, bg, attrs);
            let marker_next = matches!(items.get(i + 1).map(|n| n.hit), Some(TabHit::More(_)));
            if matches!(item.hit, TabHit::Tab(_)) && !marker_next {
                put(bar, item.to, TAB_EDGE, t.dim, t.bar_bg, 0);
            }
            used = item.to;
        }
        let mut end = w;
        // Without the sidebar nothing else names the workspace.
        if let (0, Some(ws)) = (x0, s.workspaces.get(s.ws)) {
            let name = workspace_tag(&ws.name, w);
            let from = w.saturating_sub(name.chars().count() + 1);
            if from > used + 1 {
                end = from;
                put(bar, from, &name, t.accent, t.bar_bg, attr::BOLD);
            }
        }
        let room = end.saturating_sub(used + 2);
        if room >= 2 {
            let waiting = s
                .workspaces
                .iter()
                .flat_map(|w| &w.tabs)
                .flat_map(|t| &t.panes)
                .filter(|p| !p.dead && p.status == Status::Blocked)
                .count();
            if waiting > 0 {
                let mut label = format!("!{waiting}");
                if room >= label.len() + 8 {
                    label.push_str(" waiting");
                }
                if room >= label.len() {
                    put(
                        bar,
                        end - label.len() - 1,
                        &label,
                        t.waiting,
                        t.bar_bg,
                        attr::BOLD,
                    );
                }
            }
        }
    }

    if x0 > 0 {
        let side = rows + usize::from(area.y);
        let add_row = s.workspaces.len() + 2;
        for (y, line) in lines.iter_mut().enumerate().take(side) {
            fill(line, 0, x0 - 1, t.sidebar_bg);
            let (line, edge) = line.split_at_mut(x0 - 1);
            edge[0] = Cell {
                ch: '│',
                fg: t.dim,
                ..Cell::default()
            };
            if y == 0 {
                section(line, "WORKSPACES", s);
            } else if let Some(ws) = s.workspaces.get(y - 1) {
                let current = y - 1 == s.ws;
                let (fg, bg) = if current {
                    (t.accent_fg, t.accent)
                } else {
                    (t.bar_fg, t.sidebar_bg)
                };
                if current {
                    fill(line, 0, x0 - 1, bg);
                    put(
                        line,
                        0,
                        if t.ascii_marks { ">" } else { "›" },
                        fg,
                        bg,
                        attr::BOLD,
                    );
                }
                let count = ws.tabs.len().to_string();
                let room = (x0 - 1).saturating_sub(count.len() + 5);
                let name: String = ws.name.chars().take(room).collect();
                put(line, 2, &name, fg, bg, if current { attr::BOLD } else { 0 });
                let at = (x0 - 1).saturating_sub(count.len() + 1);
                put(line, at, &count, if current { fg } else { t.dim }, bg, 0);
                let urgent = ws
                    .tabs
                    .iter()
                    .enumerate()
                    .filter_map(|(ti, tab)| mark(tab, current && ti == ws.active))
                    .min_by_key(|(ch, _)| "!●✓×·".chars().position(|c| c == *ch));
                if let Some((ch, colour)) = urgent {
                    line[at.saturating_sub(2)] = Cell {
                        ch: display_mark(ch, t.ascii_marks),
                        fg: if current {
                            fg
                        } else if ch == '!' {
                            t.waiting
                        } else {
                            colour
                        },
                        bg,
                        attrs: attr::BOLD,
                        ..Cell::default()
                    };
                }
            } else if y == add_row {
                put(line, 1, "+ workspace", t.dim, t.sidebar_bg, 0);
            }
        }

        for (y, ti, p) in s.sidebar_agents(area) {
            if y == add_row + 4 {
                section(&mut lines[y - 2][..x0 - 1], "AGENTS", s);
            }
            let (ch, state, color) = match p.status {
                Status::Blocked => ('!', "Needs input", t.waiting),
                Status::Working => ('●', "Working", t.accent),
                Status::Done => ('✓', "Done", t.dim),
                Status::Unknown => continue,
            };
            let tab = &s.workspaces[s.ws].tabs[ti];
            let label = if tab.panes.len() == 1 {
                tab.label()
            } else {
                p.name
                    .clone()
                    .or_else(|| p.host.clone())
                    .unwrap_or_else(|| format!("Pane {}", p.id))
            };
            let text = format!("{} {}", display_mark(ch, t.ascii_marks), label);
            put(
                &mut lines[y][..x0 - 1],
                1,
                &text,
                color,
                t.sidebar_bg,
                attr::BOLD,
            );
            put(
                &mut lines[y + 1][..x0 - 1],
                3,
                state,
                t.dim,
                t.sidebar_bg,
                0,
            );
        }
        let fleet = s.fleet_rows(area);
        if let Some(&(first, _)) = fleet.first() {
            let heading = s
                .config
                .keys
                .iter()
                .find(|(_, a)| *a == crate::config::Action::FleetPicker)
                .map_or_else(
                    || "CLUSTERS".to_owned(),
                    |(key, _)| {
                        format!(
                            "CLUSTERS  Ctrl+{} {}",
                            s.config.prefix.to_ascii_uppercase(),
                            crate::keys::name(*key)
                        )
                    },
                );
            section(&mut lines[first - 1][..x0 - 1], &heading, s);
        }
        for (y, id) in fleet {
            let (label, color) = if id.contains(' ') {
                (id.to_owned(), t.accent)
            } else if let Some(k) = s.config.local_clusters.get(id) {
                (format!("› {id} · {}", k.client), t.bar_fg)
            } else if let Some(m) = s.config.inventory.get(id) {
                let mut status = "○";
                for p in s
                    .workspaces
                    .iter()
                    .flat_map(|w| &w.tabs)
                    .flat_map(|t| &t.panes)
                    .filter(|p| p.host.as_deref() == Some(id))
                {
                    if p.dead {
                        status = "×"
                    } else {
                        status = "●";
                        break;
                    }
                }
                let mark = if m.style.production { "PROD " } else { "" };
                (
                    format!(" {status} {mark}{} {}", m.name, m.machine),
                    m.style.color.unwrap_or(t.accent),
                )
            } else {
                (
                    format!("{} {id}", if s.collapsed.contains(id) { "+" } else { "−" }),
                    t.bar_fg,
                )
            };
            let attrs = if id.contains('/') { 0 } else { attr::BOLD };
            put(
                &mut lines[y][..x0 - 1],
                1,
                &label,
                color,
                t.sidebar_bg,
                attrs,
            );
        }
        if side < h
            && let Some(p) = s.focused()
            && let Some(m) = p.host.as_ref().and_then(|id| s.config.inventory.get(id))
        {
            let bar = &mut lines[h - 1];
            fill(bar, 0, w, t.bar_bg);
            let env = if m.style.production {
                "PROD".into()
            } else {
                m.environment.to_ascii_uppercase()
            };
            let end = put(
                bar,
                0,
                &format!(" {env} "),
                m.style.color.unwrap_or(t.accent),
                t.bar_bg,
                attr::BOLD,
            );
            let state = if p.dead { "OFFLINE" } else { "SSH" };
            put(
                bar,
                end,
                &format!(
                    "{} · {} │ {} │ {state} {} │ {} {}",
                    m.name, m.machine, m.cluster, m.user, m.site, m.tags
                ),
                t.bar_fg,
                t.bar_bg,
                0,
            );
        } else if side < h
            && let Some(ws) = s.workspaces.get(s.ws)
        {
            let bar = &mut lines[h - 1];
            fill(bar, 0, w, t.bar_bg);
            let name = workspace_tag(&ws.name, w);
            let end = put(
                bar,
                1,
                &format!(" {name} "),
                t.accent_fg,
                t.accent,
                attr::BOLD,
            );
            if let Some(tab) = s.tab() {
                let n = tab.panes.len();
                let text = format!(
                    "Tab {}   {n} pane{}",
                    ws.active + 1,
                    if n == 1 { "" } else { "s" }
                );
                put(bar, end + 2, &text, t.bar_fg, t.bar_bg, 0);
            }
            if let Some((key, _)) = s
                .config
                .keys
                .iter()
                .find(|(_, a)| *a == crate::config::Action::Help)
            {
                let hint = format!(
                    "Ctrl+{}  {} Help ",
                    s.config.prefix.to_ascii_uppercase(),
                    crate::keys::name(*key)
                );
                put(
                    bar,
                    w.saturating_sub(hint.chars().count()),
                    &hint,
                    t.dim,
                    t.bar_bg,
                    0,
                );
            }
        }
    }

    // Prompts and transient notes take precedence over the optional footer.
    if h > 1 {
        let bar = &mut lines[h - 1];
        if let Ui::Prompt(kind, text) = &s.ui {
            fill(bar, 0, w, t.bar_bg);
            let at = put(
                bar,
                1,
                &format!(" {} ", kind.label()),
                t.accent_fg,
                t.accent,
                attr::BOLD,
            );
            let at = put(bar, at + 1, text, t.bar_fg, t.bar_bg, 0);
            let how = "Enter saves · Esc exits ";
            if at + 4 + how.chars().count() < w {
                put(bar, w - how.chars().count(), how, t.dim, t.bar_bg, 0);
            }
            screen.cursor = (at.min(w - 1) as u16, (h - 1) as u16);
            screen.modes |= mode::CURSOR_VISIBLE;
            screen.shape = Shape::Beam;
        }
        let note = match (&s.message, s.awaiting_key, &s.ui) {
            (Some(m), _, _) => m.clone(),
            (None, _, Ui::Copy) => "copy: v select  y copy  / search  n N next  q quit".into(),
            (None, _, Ui::Resize) => "resize: h j k l, any other key ends".into(),
            (None, true, _) => format!("ctrl+{} -", s.config.prefix),
            _ => String::new(),
        };
        if !note.is_empty() {
            let clipped: String = note.chars().take(w.saturating_sub(2)).collect();
            let from = w.saturating_sub(clipped.chars().count() + 2);
            fill(
                bar,
                if rows + usize::from(area.y) < h {
                    0
                } else {
                    from
                },
                w,
                t.bar_bg,
            );
            put(bar, from + 1, &clipped, t.bar_fg, t.bar_bg, attr::BOLD);
        }
    }

    match &s.ui {
        Ui::Help { query, offset } => {
            let title = query.as_ref().map_or_else(
                || "Keys  / filter  Up/Down  Esc close".to_string(),
                |q| format!("Keys /{q}"),
            );
            let mut body: Vec<_> = s
                .help_lines(query.as_deref())
                .into_iter()
                .skip(*offset)
                .take(rows.saturating_sub(2).max(1))
                .map(|l| (l, false))
                .collect();
            if body.is_empty() {
                body.push(("No matching keys".into(), false));
            }
            overlay(&mut lines, x0, cols, rows, &title, &body, s);
        }
        Ui::ThemePicker(sel) => {
            let capacity = rows.saturating_sub(2).max(1);
            let body: Vec<_> = ["Dark (Mint)", "Light", "High Contrast", "Terminal"]
                .iter()
                .enumerate()
                .skip(sel.saturating_sub(capacity - 1))
                .take(capacity)
                .map(|(i, name)| {
                    let mark = if i == s.config.preset { " *" } else { "" };
                    (format!("{name}{mark}"), i == *sel)
                })
                .collect();
            overlay(
                &mut lines,
                x0,
                cols,
                rows,
                "Theme  Up/Down preview  Enter save  Esc cancel",
                &body,
                s,
            );
        }
        Ui::Fleets { filter, sel } => {
            let entries = s.fleets(filter);
            let title = format!("Choose fleet ({})  {filter}", entries.len());
            let mut body: Vec<_> = entries
                .iter()
                .enumerate()
                .skip(sel.saturating_sub(rows.saturating_sub(5)))
                .take(rows.saturating_sub(4).max(1))
                .map(|(i, (id, n))| {
                    let detail = match n {
                        0 => "Kubernetes".into(),
                        1 => "1 SSH host".into(),
                        _ => format!("{n} SSH hosts"),
                    };
                    (format!("{id}  ·  {detail}"), i == *sel)
                })
                .collect();
            if body.is_empty() {
                body.push((
                    if filter.is_empty() {
                        "Enter to add your first cluster"
                    } else {
                        "No matching fleet"
                    }
                    .into(),
                    false,
                ));
            } else {
                body.push((
                    "Type to filter   ↑↓ select   Enter actions   Esc close".into(),
                    false,
                ));
            }
            overlay(&mut lines, x0, cols, rows, &title, &body, s);
        }
        Ui::Picker(sel) => {
            let body: Vec<(String, bool)> = s
                .workspaces
                .iter()
                .enumerate()
                .skip(sel.saturating_sub(rows.saturating_sub(3)))
                .take(rows.saturating_sub(2).max(1))
                .map(|(i, ws)| {
                    (
                        format!("{} {} ({} tabs)", i + 1, ws.name, ws.tabs.len()),
                        i == *sel,
                    )
                })
                .collect();
            overlay(&mut lines, x0, cols, rows, "workspaces", &body, s);
        }
        Ui::OpenLink(url) => {
            let width = cols.saturating_sub(8).max(8);
            let chars: Vec<char> = url.chars().collect();
            let mut body: Vec<(String, bool)> = chars
                .chunks(width)
                .map(|c| (c.iter().collect(), false))
                .collect();
            let (host, login) = link_host(url);
            body.insert(0, (format!("site: {host}"), true));
            if login {
                let warn = "the text before @ is a login name, not the site";
                body.insert(1, (warn.into(), false));
            }
            body.insert(1, (String::new(), false));
            body.push((String::new(), false));
            body.push(("y opens it, any other key cancels".into(), false));
            overlay(&mut lines, x0, cols, rows, "open this link?", &body, s);
        }
        Ui::Matches {
            query,
            pending,
            hits,
            sel,
        } => {
            let count = rows.saturating_sub(4).max(1);
            let body: Vec<_> = hits
                .iter()
                .enumerate()
                .skip(sel.saturating_sub(count - 1))
                .take(count)
                .map(|(i, h)| (h.3.clone(), i == *sel))
                .collect();
            let phase = if pending.is_empty() {
                "matches"
            } else {
                "searching"
            };
            overlay(
                &mut lines,
                x0,
                cols,
                rows,
                &format!("{phase} ({}) /{query}", hits.len()),
                &body,
                s,
            );
        }
        Ui::Goto { filter, sel } => {
            let entries: Vec<String> = if let Some(q) = filter.strip_prefix('>') {
                s.commands(q).into_iter().map(|(_, text)| text).collect()
            } else {
                s.goto_entries(filter)
                    .into_iter()
                    .map(|(text, _)| text)
                    .collect()
            };
            let agents = filter.starts_with('@');
            let title = if agents {
                let mut title = format!("Agents ({})  {filter}", entries.len());
                if filter == "@" && cols >= 60 {
                    let mut counts = [0usize; 3];
                    for p in s
                        .workspaces
                        .iter()
                        .flat_map(|w| &w.tabs)
                        .flat_map(|t| &t.panes)
                        .filter(|p| !p.dead)
                    {
                        match p.status {
                            Status::Blocked => counts[0] += 1,
                            Status::Working => counts[1] += 1,
                            Status::Done => counts[2] += 1,
                            Status::Unknown => {}
                        }
                    }
                    let [waiting, working, done] = counts;
                    title.push_str(&format!(
                        "   {waiting} waiting   {working} working   {done} done"
                    ));
                }
                title
            } else {
                format!("go to: {filter}")
            };
            let mut body: Vec<(String, bool)> = entries
                .into_iter()
                .enumerate()
                .skip(sel.saturating_sub(rows.saturating_sub(5)))
                .take(rows.saturating_sub(4).max(1))
                .map(|(i, line)| (line, i == *sel))
                .collect();
            if agents && body.is_empty() {
                body.push(("No matching agent status".into(), false));
            }
            if rows >= 5 {
                let hint = if filter.starts_with('/') {
                    "Enter all   Ctrl+W workspace   Esc close"
                } else {
                    "Up/Down select   Enter open   Esc close"
                };
                body.push((hint.into(), false));
            }
            overlay(&mut lines, x0, cols, rows, &title, &body, s);
        }
        Ui::Hosts {
            all,
            filter,
            sel,
            selected,
            details,
        } => {
            if *details
                && let Some(m) = all
                    .iter()
                    .filter(|h| s.host_matches(h, filter))
                    .nth(*sel)
                    .and_then(|h| s.config.inventory.get(h))
            {
                let body = m
                    .details()
                    .into_iter()
                    .map(|s| (s, false))
                    .collect::<Vec<_>>();
                overlay(
                    &mut lines,
                    x0,
                    cols,
                    rows,
                    "Machine · Ctrl+D back",
                    &body,
                    s,
                );
            } else {
                let open: std::collections::HashSet<_> = s
                    .workspaces
                    .iter()
                    .flat_map(|w| &w.tabs)
                    .flat_map(|t| &t.panes)
                    .filter(|p| !p.dead)
                    .filter_map(|p| p.host.as_deref())
                    .collect();
                let body: Vec<(String, bool)> = all
                    .iter()
                    .filter(|host| s.host_matches(host, filter))
                    .enumerate()
                    .skip(sel.saturating_sub(rows.saturating_sub(3)))
                    .take(rows.saturating_sub(2).max(1))
                    .map(|(i, host)| {
                        (
                            {
                                let prod = s.config.host(host).production;
                                let active = if open.contains(host.as_str()) {
                                    "  OPEN"
                                } else {
                                    ""
                                };
                                let mark = if selected.contains(host) { "* " } else { "" };
                                if let Some(m) = s.config.inventory.get(host) {
                                    let env = if prod { "PROD" } else { &m.environment };
                                    format!(
                                        "{mark}{env} {host}{active}  {}  {}  {} {}",
                                        m.machine, m.address, m.role, m.tags
                                    )
                                } else if prod && host.len() + 10 > cols {
                                    format!("{mark}PROD  {host}{active}")
                                } else {
                                    format!(
                                        "{mark}{host}{}{active}",
                                        if prod { "  PROD" } else { "" }
                                    )
                                }
                            },
                            i == *sel,
                        )
                    })
                    .collect();
                overlay(
                    &mut lines,
                    x0,
                    cols,
                    rows,
                    &if !selected.is_empty() {
                        format!(
                            "{} selected · Enter tabs · ^G grid · ^T/^V splits",
                            selected.len()
                        )
                    } else if !s.config.inventory.is_empty() {
                        format!("ssh to: {filter}   ^D details   Tab mark   ^O focus")
                    } else {
                        format!("ssh to: {filter}    ! PROD   Ctrl+O existing   Enter new")
                    },
                    &body,
                    s,
                );
            }
        }
        Ui::Menu { x, y, items, sel } => {
            let (left, top) = s.menu_corner(*x, *y, items.len());
            let left = usize::from(left);
            let width = usize::from(crate::state::MENU_WIDTH).min(w.saturating_sub(left));
            let border = usize::from(s.menu_border(items.len()));
            let (vertical, horizontal) = if t.ascii_marks {
                ("|", "-")
            } else {
                ("│", "─")
            };
            let colors = match (t.bar_bg, t.bar_fg) {
                (Color::Default, Color::Default) => {
                    (Color::Rgb(s.palette.bg), Color::Rgb(s.palette.fg))
                }
                colors => colors,
            };
            let panel = match colors {
                (
                    Color::Rgb(muster_proto::Rgb(r, g, b)),
                    Color::Rgb(muster_proto::Rgb(x, y, z)),
                ) => {
                    let tint = |a: u8, b: u8| ((7 * u16::from(a) + u16::from(b)) / 8) as u8;
                    Color::Rgb(muster_proto::Rgb(tint(r, x), tint(g, y), tint(b, z)))
                }
                _ => t.bar_bg,
            };
            for (i, line) in lines
                .iter_mut()
                .skip(usize::from(top))
                .take(items.len() + 2 * border)
                .enumerate()
            {
                let line = &mut line[left..left + width];
                let Some(row) = i.checked_sub(border).filter(|&r| r < items.len()) else {
                    let (l, r) = if t.ascii_marks {
                        ("+", "+")
                    } else if i == 0 {
                        ("╭", "╮")
                    } else {
                        ("╰", "╯")
                    };
                    let rule = format!("{l}{}{r}", horizontal.repeat(width.saturating_sub(2)));
                    put(line, 0, &rule, t.accent, panel, 0);
                    continue;
                };
                let (fg, bg, attrs) = if row == *sel {
                    (t.accent_fg, t.accent, attr::BOLD)
                } else {
                    (t.bar_fg, panel, 0)
                };
                fill(line, 0, width, bg);
                if let crate::state::MenuItem::Fleet(id, "Cancel") = &items[row] {
                    put(line, 2, &format!("Cancel · {id}"), fg, bg, attrs);
                } else {
                    put(line, 2, items[row].label(), fg, bg, attrs);
                }
                put(line, 0, vertical, t.accent, panel, 0);
                put(line, width.saturating_sub(1), vertical, t.accent, panel, 0);
            }
        }
        _ => {}
    }
    screen.lines = lines;
    screen
}

#[cfg(test)]
mod tests {
    use super::link_host;

    #[test]
    fn sr_11_the_site_shown_is_the_one_the_link_goes_to() {
        for (url, host, login) in [
            ("https://real.example/target", "real.example", false),
            (
                "https://accounts.google.com@evil.example/login",
                "evil.example",
                true,
            ),
            (
                "https://a.com:b@c.com@Evil.Example:8443/x@y",
                "evil.example",
                true,
            ),
            ("http://good.com\\@evil.example/", "good.com", false),
            ("https://[::1]:8080/a", "::1", false),
            (
                "https://evil.example?next=https://good.com/",
                "evil.example",
                false,
            ),
            ("https://evil.example#@good.com", "evil.example", false),
            ("https://", "", false),
        ] {
            assert_eq!(link_host(url), (host.to_string(), login), "{url}");
        }
    }
}
