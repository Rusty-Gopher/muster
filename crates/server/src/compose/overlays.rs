use super::*;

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

pub(super) fn draw(s: &State, area: Rect, screen: &mut Screen) {
    let lines = &mut screen.lines;
    let w = lines[0].len();
    let t = s.theme();
    let (x0, cols, rows) = (area.x as usize, area.w as usize, area.h as usize);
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
            overlay(lines, x0, cols, rows, &title, &body, s);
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
                lines,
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
            overlay(lines, x0, cols, rows, &title, &body, s);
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
            overlay(lines, x0, cols, rows, "workspaces", &body, s);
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
            overlay(lines, x0, cols, rows, "open this link?", &body, s);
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
                lines,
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
            overlay(lines, x0, cols, rows, &title, &body, s);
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
                overlay(lines, x0, cols, rows, "Machine · Ctrl+D back", &body, s);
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
                    lines,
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
}
