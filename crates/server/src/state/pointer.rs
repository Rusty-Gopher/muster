use super::*;

impl State {
    pub fn end_drag(&mut self) {
        self.drag = None;
        if std::mem::take(&mut self.selecting) {
            self.copy = Copy::default();
        }
    }

    fn select_to(&mut self, start: (i32, usize), x: u16, y: u16) {
        self.drag_at = (x, y);
        if let (Some(r), Some(p)) = (self.focus_rect(), self.focused()) {
            let line = (y.clamp(r.y, r.y + r.h - 1) - r.y) as i32 - p.term.offset() as i32;
            let col = (x.clamp(r.x, r.x + r.w - 1) - r.x) as usize;
            self.copy = Copy {
                line,
                col,
                anchor: Some(start),
                query: String::new(),
            };
            self.selecting = true;
        }
    }

    /// Which way a selection held past the pane's edge scrolls; `None` when there is nothing to do.
    pub fn edge(&self) -> Option<i32> {
        if !self.selecting || !matches!(self.drag, Some(Drag::Select(_))) {
            return None;
        }
        let (r, p, y) = (self.focus_rect()?, self.focused()?, self.drag_at.1);
        // The pointer cannot leave the screen, so its first and last rows count as past the edge.
        if (y < r.y || y == 0) && p.term.offset() < p.term.history() {
            Some(1)
        } else if (y >= r.y + r.h || y + 1 >= self.size.1) && p.term.offset() > 0 {
            Some(-1)
        } else {
            None
        }
    }

    pub fn edge_scroll(&mut self) {
        let (Some(way), Some(Drag::Select(start))) = (self.edge(), self.drag.clone()) else {
            return;
        };
        if let Some(p) = self.focused_mut() {
            p.term.scroll(way * WHEEL_LINES);
        }
        self.select_to(start, self.drag_at.0, self.drag_at.1);
    }

    fn badge_at(&self, x: u16, y: u16) -> Option<u64> {
        let t = self.tab()?;
        t.place(self.area()).0.into_iter().find_map(|(id, r)| {
            let (from, text) = crate::compose::scroll_badge(self, t.pane(id)?, r)?;
            let to = from + text.chars().count();
            (y == r.y && (from..to).contains(&(x as usize))).then_some(id)
        })
    }

    /// One click goes to the tab; a second one soon after asks for a new name.
    fn click_tab(&mut self, wi: usize, ti: usize, spawn: Spawn, fx: &mut Vec<Effect>) {
        let Some(w) = self.workspaces.get_mut(wi).filter(|w| ti < w.tabs.len()) else {
            return;
        };
        w.active = ti;
        self.ws = wi;
        let now = Instant::now();
        let again = self
            .last_click
            .is_some_and(|(w, t, at)| (w, t) == (wi, ti) && now.duration_since(at) < DOUBLE_CLICK);
        // Kept either way: a third quick click must not cancel the question it just opened.
        self.last_click = Some(if again {
            (usize::MAX, 0, now)
        } else {
            (wi, ti, now)
        });
        if again {
            self.run(Action::RenameTab, spawn, fx);
        }
    }

    pub(super) fn mouse(&mut self, m: Mouse, spawn: Spawn, fx: &mut Vec<Effect>) {
        if self.ui == Ui::Copy && m.button & 64 != 0 {
            let key = if m.button & 1 == 0 {
                Key::Up
            } else {
                Key::Down
            };
            let mut copy = std::mem::take(&mut self.copy);
            if let Some(p) = self.focused_mut() {
                for _ in 0..WHEEL_LINES {
                    copy.key(&mut p.term, key);
                }
            }
            self.copy = copy;
        }
        let down = !m.release && m.button & !3 == 0;
        if let Ui::Menu { x, y, items, sel } = self.ui.clone() {
            let (left, top) = self.menu_corner(x, y, items.len());
            let row = m
                .y
                .checked_sub(top + self.menu_border(items.len()))
                .map(usize::from)
                .filter(|r| *r < items.len() && (left + 1..left + MENU_WIDTH - 1).contains(&m.x));
            if down {
                self.ui = Ui::Normal;
                if let (0, Some(a)) = (m.button, row.and_then(|r| items.get(r))) {
                    self.select_menu(a, spawn, fx);
                }
            } else if m.button & 32 != 0 {
                let sel = row.unwrap_or(sel);
                self.ui = Ui::Menu { x, y, items, sel };
            }
            return;
        }
        // A click anywhere leaves a question or a list, like Esc.
        let fresh = self
            .last_click
            .is_some_and(|(_, _, at)| at.elapsed() < DOUBLE_CLICK);
        if down && !fresh {
            match self.ui {
                Ui::Prompt(Prompt::Search, _) => self.ui = Ui::Copy,
                Ui::Prompt(..)
                | Ui::Help { .. }
                | Ui::ThemePicker(_)
                | Ui::Fleets { .. }
                | Ui::Picker(_)
                | Ui::Hosts { .. }
                | Ui::Matches { .. }
                | Ui::Goto { .. }
                | Ui::OpenLink(_) => self.ui = Ui::Normal,
                _ => {}
            }
        }
        if self.ui != Ui::Normal {
            return;
        }
        let area = self.area();
        if self.drag == Some(Drag::Sidebar) {
            if m.release {
                self.drag = None;
            } else {
                let most = self
                    .size
                    .0
                    .saturating_sub(PANES_MIN)
                    .clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                self.config.sidebar_width = (m.x + 1).clamp(SIDEBAR_MIN, most);
                self.relayout();
            }
            return;
        }
        if area.x > 0 && !m.release && m.button == 0 && m.x + 1 == area.x {
            self.drag = Some(Drag::Sidebar);
            return;
        }
        // A drag that began in a pane stays with it, wherever the pointer goes.
        let dragging = self.drag.is_some() && (m.release || m.button & 32 != 0);
        if !dragging && m.y >= area.y + area.h {
            return;
        }
        if !dragging && self.tabbar() && m.y == 0 && m.x >= area.x {
            if !m.release && m.button == 0 {
                let hit = crate::compose::tabbar_items(self)
                    .into_iter()
                    .find(|i| (i.from..i.to).contains(&(m.x as usize)))
                    .map(|i| i.hit);
                match hit {
                    Some(TabHit::Tab(ti)) => self.click_tab(self.ws, ti, spawn, fx),
                    Some(TabHit::New) => self.run(Action::NewTab, spawn, fx),
                    Some(TabHit::More(ti)) => {
                        if let Some(w) = self
                            .workspaces
                            .get_mut(self.ws)
                            .filter(|w| ti < w.tabs.len())
                        {
                            w.active = ti;
                        }
                        self.last_click = None;
                    }
                    None => {}
                }
            }
            if !m.release && m.button == 2 {
                let hit = crate::compose::tabbar_items(self)
                    .into_iter()
                    .find(|i| (i.from..i.to).contains(&(m.x as usize)))
                    .and_then(|i| match i.hit {
                        TabHit::Tab(ti) => Some(ti),
                        _ => None,
                    });
                if let (Some(ti), Some(w)) = (hit, self.workspaces.get_mut(self.ws)) {
                    w.active = ti;
                    self.open_menu(m.x, m.y + 1, TAB_MENU);
                }
            }
            return;
        }
        if !dragging && m.x < area.x {
            // Row 0 is the heading.
            let Some(row) = (m.y as usize).checked_sub(1) else {
                return;
            };
            if !m.release
                && m.button == 2
                && let Some((_, id)) = self
                    .fleet_rows(area)
                    .into_iter()
                    .find(|(y, _)| *y == usize::from(m.y))
            {
                let id = id.to_owned();
                if id.contains(' ') {
                    self.setup_tab(&id, spawn);
                    return;
                }
                self.cluster_menu(id, m.x, m.y, spawn);
                return;
            }
            if !m.release && m.button == 0 {
                if let Some(id) = self
                    .fleet_rows(area)
                    .into_iter()
                    .find(|(y, _)| *y == usize::from(m.y))
                    .map(|(_, id)| id.to_owned())
                {
                    if id.contains(' ') {
                        self.setup_tab(&id, spawn)
                    } else if self.config.local_clusters.contains_key(&id) {
                        self.fleet_tab(&id, "o", spawn)
                    } else if !id.contains('/') {
                        if !self.collapsed.remove(&id) {
                            self.collapsed.insert(id);
                        }
                    } else if let Some((wi, ti, pid)) =
                        self.workspaces.iter().enumerate().find_map(|(wi, w)| {
                            w.tabs.iter().enumerate().find_map(|(ti, t)| {
                                t.panes
                                    .iter()
                                    .find(|p| !p.dead && p.host.as_ref() == Some(&id))
                                    .map(|p| (wi, ti, p.id))
                            })
                        })
                    {
                        self.go(wi, ti, pid);
                    } else {
                        self.open_host(id, spawn)
                    }
                    return;
                }
                let agent = self
                    .sidebar_agents(area)
                    .find(|(y, _, _)| (*y..=*y + 1).contains(&usize::from(m.y)))
                    .map(|(_, ti, p)| (ti, p.id));
                if let Some((ti, id)) = agent {
                    self.go(self.ws, ti, id);
                } else if row == self.workspaces.len() + 1 {
                    self.new_workspace(String::new(), spawn);
                } else if row < self.workspaces.len() {
                    self.ws = row;
                    let now = Instant::now();
                    let again = self.last_click.is_some_and(|(w, t, at)| {
                        (w, t) == (row, usize::MAX) && now.duration_since(at) < DOUBLE_CLICK
                    });
                    self.last_click = Some(if again {
                        (usize::MAX, 0, now)
                    } else {
                        (row, usize::MAX, now)
                    });
                    if again {
                        self.run(Action::RenameWorkspace, spawn, fx);
                    }
                }
            }
            if !m.release && m.button == 2 && row < self.workspaces.len() {
                self.ws = row;
                self.open_menu(m.x, m.y + 1, WORKSPACE_MENU);
            }
            return;
        }
        let (press, moving) = (
            !m.release && m.button & !3 == 0,
            m.button & 32 != 0 && m.button & 64 == 0,
        );
        if m.release {
            match self.drag.take() {
                Some(Drag::Border(_)) => return,
                Some(Drag::Select(_)) if self.selecting => {
                    self.selecting = false;
                    let copy = std::mem::take(&mut self.copy);
                    if let (Some((a, b)), Some(p)) = (copy.selection(), self.focused()) {
                        let text = crate::copy::text(&p.term, a, b);
                        self.message = Some(format!("copied {} characters", text.chars().count()));
                        fx.push(Effect::Copy(text));
                    }
                    return;
                }
                _ => {}
            }
        }
        if moving {
            match self.drag.clone() {
                Some(Drag::Border(path)) => {
                    if let Some(t) = self.tab_mut() {
                        t.tree.set_border(area, &path, m.x, m.y);
                    }
                    self.relayout();
                    return;
                }
                Some(Drag::Select(start)) => {
                    self.select_to(start, m.x, m.y);
                    return;
                }
                Some(Drag::Sidebar) | None => {}
            }
        }
        let badge = (press && m.button == 0).then(|| self.badge_at(m.x, m.y));
        let Some(t) = self.tab_mut() else { return };
        if let Some(id) = badge.flatten() {
            t.focus = id;
            if let Some(p) = t.pane_mut(id) {
                p.term.scroll_bottom();
            }
            return;
        }
        if press && !t.zoom {
            let mut path = Vec::new();
            if t.tree.find_border(area, m.x, m.y, &mut path) {
                self.drag = Some(Drag::Border(path));
                return;
            }
        }
        let Some((id, r)) = t
            .place(area)
            .0
            .into_iter()
            .find(|(_, r)| r.contains(m.x as i32, m.y as i32))
        else {
            return;
        };
        // The wheel works on the pane under the pointer and leaves the focus alone.
        if id != t.focus && m.button & 64 == 0 {
            // The first press on another pane only moves the focus there.
            if !m.release && m.button & !3 == 0 {
                t.focus = id;
            }
            return;
        }
        let Some(p) = t.pane_mut(id) else { return };
        let modes = p.term.modes();
        let wants = modes & (mode::MOUSE_CLICK | mode::MOUSE_DRAG | mode::MOUSE_MOTION) != 0;
        if !m.release && m.button == 16 {
            let (line, col) = (
                (m.y - r.y) as i32 - p.term.offset() as i32,
                (m.x - r.x) as usize,
            );
            if let Some(url) = p.term.link_at(line, col) {
                self.ui = Ui::OpenLink(url);
            }
            return;
        }
        if !wants && press && m.button == 0 {
            let start = (
                (m.y - r.y) as i32 - p.term.offset() as i32,
                (m.x - r.x) as usize,
            );
            self.drag = Some(Drag::Select(start));
            return;
        }
        if !wants {
            if m.button & 64 != 0 {
                let up = m.button & 1 == 0;
                if modes & mode::ALT_SCREEN != 0 {
                    let app = modes & mode::APP_CURSOR != 0;
                    let arrow: &[u8] = match (up, app) {
                        (true, true) => b"\x1bOA",
                        (true, false) => b"\x1b[A",
                        (false, true) => b"\x1bOB",
                        (false, false) => b"\x1b[B",
                    };
                    self.send_to(id, arrow.repeat(WHEEL_LINES as usize));
                } else {
                    p.term.scroll(if up { WHEEL_LINES } else { -WHEEL_LINES });
                }
            }
            return;
        }
        let (moving, held) = (m.button & 32 != 0, m.button & 3 != 3);
        let allowed = modes & mode::MOUSE_MOTION != 0 || (held && modes & mode::MOUSE_DRAG != 0);
        if moving && !allowed {
            return;
        }
        let (x, y) = (m.x - r.x, m.y - r.y);
        let bytes = if modes & mode::MOUSE_SGR != 0 {
            format!(
                "\x1b[<{};{};{}{}",
                m.button,
                x + 1,
                y + 1,
                if m.release { 'm' } else { 'M' }
            )
            .into_bytes()
        } else if x < 223 && y < 223 && m.button < 96 {
            let b = if m.release { 3 } else { m.button as u8 };
            vec![0x1b, b'[', b'M', 32 + b, 33 + x as u8, 33 + y as u8]
        } else {
            return;
        };
        let _ = p.input.try_send(bytes);
    }
}
