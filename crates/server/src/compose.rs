//! Builds the full screen the client draws: sidebar, pane, status bar, overlays.

mod overlays;
mod panes;
mod sidebar;
mod tabs;

pub use panes::scroll_badge;
pub use tabs::{TabHit, TabItem, tabbar_items, workspace_tag};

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

pub fn compose(s: &State) -> Screen {
    let (w, h) = (s.size.0.max(1) as usize, s.size.1.max(1) as usize);
    let area = s.area();
    let mut screen = Screen {
        lines: vec![vec![Cell::default(); w]; h],
        cursor: (0, 0),
        shape: Shape::Block,
        modes: 0,
        kitty: 0,
    };
    panes::draw(s, area, &mut screen);
    let mouse = if s.config.mouse {
        mode::MOUSE_CLICK | mode::MOUSE_DRAG | mode::MOUSE_SGR
    } else {
        0
    };
    screen.modes |= mouse;
    // While a menu is open the pointer is followed without a button held.
    if s.config.mouse && matches!(s.ui, Ui::Menu { .. }) {
        screen.modes |= mode::MOUSE_MOTION;
    }

    tabs::draw(s, area, &mut screen);
    sidebar::draw(s, area, &mut screen);
    footer(s, area, &mut screen);
    overlays::draw(s, area, &mut screen);
    screen
}

fn footer(s: &State, area: Rect, screen: &mut Screen) {
    let lines = &mut screen.lines;
    let (w, h) = (lines[0].len(), lines.len());
    let rows = area.h as usize;
    let t = s.theme();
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
