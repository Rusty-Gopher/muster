//! Builds the full screen the client draws: sidebar, pane, status bar, overlays.

use crate::state::{SideRow, State, Ui};
use muster_proto::{Cell, Color, Shape, attr, mode};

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

pub fn compose(s: &State) -> Screen {
    let (w, h) = (s.size.0.max(1) as usize, s.size.1.max(1) as usize);
    let (x0, cols, rows) = s.area();
    let (x0, cols, rows) = (x0 as usize, cols as usize, rows as usize);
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
        mode::MOUSE_CLICK | mode::MOUSE_SGR
    } else {
        0
    };

    if let Some(p) = s.focused() {
        let snap = p.term.snapshot();
        for (y, row) in snap.lines.iter().enumerate().take(rows) {
            for (x, cell) in row.iter().enumerate().take(cols) {
                lines[y][x0 + x] = *cell;
            }
        }
        if s.ui == Ui::Normal {
            screen.cursor = (
                (x0 + snap.cursor.0 as usize).min(w - 1) as u16,
                snap.cursor.1.min(rows as u16 - 1),
            );
            screen.shape = snap.shape;
            screen.kitty = snap.kitty;
            screen.modes = snap.modes;
            if snap.modes & (mode::MOUSE_CLICK | mode::MOUSE_DRAG | mode::MOUSE_MOTION) != 0 {
                screen.modes |= mode::MOUSE_SGR;
            }
        }
        if p.term.offset() > 0 {
            let note = format!(" -{} ", p.term.offset());
            let at = (x0 + cols).saturating_sub(note.len());
            put(&mut lines[0], at, &note, t.bar_fg, t.accent, 0);
        }
    }
    screen.modes |= mouse;
    let copying = s.ui == Ui::Copy || matches!(s.ui, Ui::Prompt(crate::state::Prompt::Search, _));
    if let Some(p) = s.focused().filter(|_| copying) {
        let offset = p.term.offset() as i32;
        if let Some((a, b)) = s.copy.selection() {
            for (y, line) in lines.iter_mut().enumerate().take(rows) {
                let l = y as i32 - offset;
                for (x, cell) in line.iter_mut().skip(x0).take(cols).enumerate() {
                    if (l, x) >= a && (l, x) <= b {
                        cell.attrs ^= attr::REVERSE;
                    }
                }
            }
        }
        let y = (s.copy.line + offset).clamp(0, rows as i32 - 1) as u16;
        screen.cursor = ((x0 + s.copy.col).min(w - 1) as u16, y);
        screen.modes |= mode::CURSOR_VISIBLE;
    }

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
                    let active = *wi == s.ws && *ti == ws.active;
                    let label: String = format!("{} {}", ti + 1, ws.tabs[*ti].label())
                        .chars()
                        .take(x0 - 4)
                        .collect();
                    let (fg, bg) = if active {
                        (t.bar_fg, t.accent)
                    } else {
                        (Color::Default, Color::Default)
                    };
                    if active {
                        fill(line, 1, x0 - 1, bg);
                    }
                    put(line, 2, &label, fg, bg, 0);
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
                let label: String = format!(" {} {} ", ti + 1, tab.label())
                    .chars()
                    .take(24)
                    .collect();
                let (fg, bg) = if ti == ws.active {
                    (t.bar_fg, t.accent)
                } else {
                    (t.dim, t.bar_bg)
                };
                at = put(bar, at, &label, fg, bg, 0);
            }
        }
        let note = match (&s.message, s.awaiting_key) {
            (Some(m), _) => m.clone(),
            (None, _) if s.ui == Ui::Copy => {
                "copy: v select  y copy  / search  n N next  q quit".into()
            }
            (None, true) => format!("ctrl+{} -", s.config.prefix),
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
        _ => {}
    }
    screen.lines = lines;
    screen
}
