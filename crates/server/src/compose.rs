//! Builds the full screen the client draws: sidebar, pane, status bar, overlays.

use crate::state::{SideRow, State, Ui};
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

fn overlay(
    lines: &mut [Vec<Cell>],
    x0: usize,
    cols: usize,
    rows: usize,
    title: &str,
    body: &[(String, bool)],
    s: &State,
) {
    let t = &s.config.theme;
    let width = body
        .iter()
        .map(|(l, _)| l.chars().count())
        .max()
        .unwrap_or(0)
        .max(title.len())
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
                put(line, left + 2, title, t.accent, t.bar_bg, attr::BOLD);
            }
            Some((text, selected)) => {
                let clipped: String = text.chars().take(width - 4).collect();
                put(
                    line,
                    left + 2,
                    &clipped,
                    t.bar_fg,
                    t.bar_bg,
                    if *selected { attr::REVERSE } else { 0 },
                );
            }
            None => {}
        }
    }
}

fn mark(tab: &crate::state::Tab) -> Option<(char, Color)> {
    if tab.dead() {
        return Some(('×', Color::Indexed(9)));
    }
    match tab.status() {
        Status::Unknown if tab.active() => return Some(('·', Color::Indexed(244))),
        _ => {}
    }
    match tab.status() {
        Status::Unknown => None,
        Status::Working => Some(('●', Color::Indexed(11))),
        Status::Blocked => Some(('!', Color::Indexed(9))),
        Status::Done => Some(('✓', Color::Indexed(10))),
    }
}

pub fn compose(s: &State) -> Screen {
    let (w, h) = (s.size.0.max(1) as usize, s.size.1.max(1) as usize);
    let area = s.area();
    let (x0, cols, rows) = (area.x as usize, area.w as usize, area.h as usize);
    let t = &s.config.theme;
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
        let (panes, borders) = tab.place(area);
        let focus = panes
            .iter()
            .find(|(id, _)| *id == tab.focus)
            .map(|(_, r)| *r)
            .unwrap_or_default();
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
            if p.term.offset() > 0 && ry < h {
                let note = format!(" -{} ", p.term.offset());
                put(
                    &mut lines[ry],
                    (rx + r.w as usize).saturating_sub(note.len()).max(rx),
                    &note,
                    t.bar_fg,
                    t.accent,
                    0,
                );
            }
            let style = p.host.as_ref().map(|h| s.config.host(h));
            if let (Some(host), true) = (&p.host, style.as_ref().is_some_and(|st| st.production)) {
                let badge = format!(" PROD {host} ");
                let at = (rx + r.w as usize)
                    .saturating_sub(badge.chars().count())
                    .max(rx);
                put(
                    &mut lines[ry.min(h - 1)],
                    at,
                    &badge,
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
                screen.cursor = (
                    (rx + s.copy.col).min(w - 1) as u16,
                    (ry + y).min(h - 1) as u16,
                );
                screen.modes |= mode::CURSOR_VISIBLE;
            }
        }
    }
    screen.modes |= mouse;

    if x0 > 0 {
        for (y, line) in lines.iter_mut().enumerate().take(rows) {
            fill(line, 0, x0 - 1, Color::Default);
            line[x0 - 1] = Cell {
                ch: '│',
                fg: t.dim,
                ..Cell::default()
            };
            match s.sidebar_rows().get(y) {
                Some(SideRow::Workspace(wi)) => {
                    let current = *wi == s.ws;
                    let name: String = s.workspaces[*wi].name.chars().take(x0 - 3).collect();
                    put(
                        line,
                        1,
                        &name,
                        if current { t.accent } else { t.dim },
                        Color::Default,
                        attr::BOLD,
                    );
                }
                Some(SideRow::Tab(wi, ti)) => {
                    let ws = &s.workspaces[*wi];
                    let tab = &ws.tabs[*ti];
                    let active = *wi == s.ws && *ti == ws.active;
                    let style = tab.host().map(|h| s.config.host(h)).unwrap_or_default();
                    let prod = if style.production { "PROD " } else { "" };
                    let label: String = format!("{} {prod}{}", ti + 1, tab.label())
                        .chars()
                        .take(x0 - 4)
                        .collect();
                    let plain = if style.production {
                        Color::Indexed(9)
                    } else {
                        style.color.unwrap_or(Color::Default)
                    };
                    let (fg, bg) = if active {
                        (
                            t.bar_fg,
                            if style.production {
                                Color::Indexed(1)
                            } else {
                                t.accent
                            },
                        )
                    } else {
                        (plain, Color::Default)
                    };
                    if active {
                        fill(line, 1, x0 - 1, bg);
                    }
                    put(line, 2, &label, fg, bg, 0);
                    if let Some((ch, colour)) = mark(tab) {
                        line[1] = Cell {
                            ch,
                            fg: if active { t.bar_fg } else { colour },
                            bg,
                            attrs: attr::BOLD,
                            ..Cell::default()
                        };
                    }
                }
                None => {}
            }
        }
    }

    if h > rows {
        let bar = &mut lines[h - 1];
        fill(bar, 0, w, t.bar_bg);
        let mut at = 1;
        if let Ui::Prompt(kind, text) = &s.ui {
            at = put(
                bar,
                at,
                &format!("{}: {text}", kind.label()),
                t.bar_fg,
                t.bar_bg,
                0,
            );
            screen.cursor = (at.min(w - 1) as u16, (h - 1) as u16);
            screen.modes |= mode::CURSOR_VISIBLE;
            screen.shape = Shape::Beam;
        } else if let Some(ws) = s.workspaces.get(s.ws) {
            at = put(
                bar,
                at,
                &format!("{} ", ws.name),
                t.accent,
                t.bar_bg,
                attr::BOLD,
            );
            for (ti, tab) in ws.tabs.iter().enumerate() {
                let state = mark(tab).map_or(String::new(), |(ch, _)| ch.to_string());
                let style = tab.host().map(|h| s.config.host(h)).unwrap_or_default();
                let prod = if style.production { "PROD " } else { "" };
                let label: String = format!(" {state}{} {prod}{} ", ti + 1, tab.label())
                    .chars()
                    .take(28)
                    .collect();
                let quiet = if style.production {
                    Color::Indexed(9)
                } else {
                    style.color.unwrap_or(t.dim)
                };
                let (fg, bg) = if ti == ws.active {
                    (
                        t.bar_fg,
                        if style.production {
                            Color::Indexed(1)
                        } else {
                            t.accent
                        },
                    )
                } else {
                    (quiet, t.bar_bg)
                };
                at = put(bar, at, &label, fg, bg, 0);
            }
        }
        let note = match (&s.message, s.awaiting_key, &s.ui) {
            (Some(m), _, _) => m.clone(),
            (None, _, Ui::Copy) => "copy: v select  y copy  / search  n N next  q quit".into(),
            (None, _, Ui::Resize) => "resize: h j k l, any other key ends".into(),
            (None, true, _) => format!("ctrl+{} -", s.config.prefix),
            _ => String::new(),
        };
        if !note.is_empty() {
            let room = w.saturating_sub(at + 2);
            let clipped: String = note.chars().take(room).collect();
            put(
                bar,
                w.saturating_sub(clipped.chars().count() + 1),
                &clipped,
                t.bar_fg,
                t.bar_bg,
                attr::BOLD,
            );
        }
    }

    match &s.ui {
        Ui::Help => {
            let body: Vec<(String, bool)> =
                s.help_lines().into_iter().map(|l| (l, false)).collect();
            overlay(
                &mut lines,
                x0,
                cols,
                rows,
                "keys (any key closes)",
                &body,
                s,
            );
        }
        Ui::Picker(sel) => {
            let body: Vec<(String, bool)> = s
                .workspaces
                .iter()
                .enumerate()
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
            body.push((String::new(), false));
            body.push(("y opens it, any other key cancels".into(), false));
            overlay(&mut lines, x0, cols, rows, "open this link?", &body, s);
        }
        Ui::Goto { filter, sel } => {
            let body: Vec<(String, bool)> = s
                .goto_entries(filter)
                .into_iter()
                .take(rows.saturating_sub(4).max(1))
                .enumerate()
                .map(|(i, (line, _))| (line, i == *sel))
                .collect();
            overlay(
                &mut lines,
                x0,
                cols,
                rows,
                &format!("go to: {filter}"),
                &body,
                s,
            );
        }
        Ui::Hosts { all, filter, sel } => {
            let body: Vec<(String, bool)> = all
                .iter()
                .filter(|host| host.contains(filter.as_str()))
                .take(rows.saturating_sub(4).max(1))
                .enumerate()
                .map(|(i, host)| {
                    (
                        if s.config.host(host).production {
                            format!("{host}  PROD")
                        } else {
                            host.clone()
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
                &format!("ssh to: {filter}"),
                &body,
                s,
            );
        }
        _ => {}
    }
    screen.lines = lines;
    screen
}
