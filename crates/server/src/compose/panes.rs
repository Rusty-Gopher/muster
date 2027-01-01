use super::*;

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

pub(super) fn draw(s: &State, area: Rect, screen: &mut Screen) {
    let lines = &mut screen.lines;
    let (w, h) = (lines[0].len(), lines.len());
    let t = s.theme();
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
}
