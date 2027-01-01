use super::*;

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

pub(super) fn draw(s: &State, area: Rect, screen: &mut Screen) {
    let lines = &mut screen.lines;
    let w = lines[0].len();
    let t = s.theme();
    let x0 = area.x as usize;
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
}
