use super::*;

fn section(line: &mut [Cell], title: &str, s: &State) {
    let t = s.theme();
    fill(line, 0, line.len(), t.bar_bg);
    let end = put(line, 1, title, t.accent, t.bar_bg, attr::BOLD);
    for cell in line.iter_mut().skip(end + 1) {
        cell.ch = if t.ascii_marks { '-' } else { '─' };
        cell.fg = t.dim;
    }
}

pub(super) fn draw(s: &State, area: Rect, screen: &mut Screen) {
    let lines = &mut screen.lines;
    let (w, h) = (lines[0].len(), lines.len());
    let t = s.theme();
    let (x0, rows) = (area.x as usize, area.h as usize);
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
}
