use super::*;

fn picker_key(key: Key, filter: &mut String, sel: &mut usize, count: usize) {
    match key {
        Key::Up | Key::Ctrl('p') => *sel = sel.saturating_sub(1),
        Key::Down | Key::Ctrl('n') => *sel = (*sel + 1).min(count.saturating_sub(1)),
        Key::Backspace => {
            filter.pop();
            *sel = 0;
        }
        Key::Char(c) if filter.chars().count() < MAX_NAME => {
            filter.push(c);
            *sel = 0;
        }
        _ => {}
    }
}

impl State {
    fn send_keys(&mut self, bytes: Vec<u8>) {
        if let Some(id) = self.tab().map(|t| t.focus) {
            self.send_to(id, bytes);
        }
    }

    /// Passes the user's own input to a pane of the current tab.
    pub(super) fn send_to(&mut self, id: u64, bytes: Vec<u8>) {
        let Some(p) = self.tab_mut().and_then(|t| t.pane_mut(id)) else {
            return;
        };
        if p.term.offset() > 0 {
            p.term.scroll_bottom();
        }
        if p.status == Status::Done {
            p.status = Status::Unknown;
        }
        if p.input.try_send(bytes).is_err() {
            self.message =
                Some("input dropped: entire input rejected, queue full or closed".into());
        }
    }

    /// Scrolls the focused pane, or gives the key back when it belongs to someone else.
    fn scroll_key(&mut self, key: Scroll, spawn: Spawn, fx: &mut Vec<Effect>) -> Option<Token> {
        if self.ui == Ui::Copy && !self.awaiting_key {
            let key = match key {
                Scroll::PageUp => Key::PageUp,
                Scroll::PageDown => Key::PageDown,
                Scroll::Top => Key::Char('g'),
                Scroll::Bottom => Key::Char('G'),
            };
            self.key(key, spawn, fx);
            return None;
        }
        let free = self.ui == Ui::Normal && !self.awaiting_key;
        let pane = self
            .focused_mut()
            .filter(|p| free && p.term.modes() & mode::ALT_SCREEN == 0);
        let Some(p) = pane else {
            return Some(Token::Raw(key.bytes()));
        };
        // One line stays in view, so the eye can follow.
        let page = (p.term.size().1 as i32 - 1).max(1);
        match key {
            Scroll::PageUp => p.term.scroll(page),
            Scroll::PageDown => p.term.scroll(-page),
            Scroll::Top => p.term.scroll(p.term.history() as i32),
            Scroll::Bottom => p.term.scroll_bottom(),
        }
        None
    }

    pub fn on_tokens(&mut self, tokens: Vec<Token>, spawn: Spawn) -> Vec<Effect> {
        let mut fx = Vec::new();
        let before = self.focused().map(|p| p.id);
        for t in tokens {
            let t = match t {
                Token::Scroll(k) => match self.scroll_key(k, spawn, &mut fx) {
                    Some(t) => t,
                    None => continue,
                },
                t => t,
            };
            match t {
                Token::Scroll(_) => {}
                Token::Prefix if self.ui != Ui::Normal => {}
                Token::Prefix if self.awaiting_key => {
                    self.awaiting_key = false;
                    self.send_keys(vec![self.config.prefix_byte()]);
                }
                Token::Prefix => self.awaiting_key = true,
                Token::Raw(b) => {
                    let mut rest = b.as_slice();
                    while !rest.is_empty() {
                        if !self.awaiting_key && self.ui == Ui::Normal {
                            if !self.focused().is_some_and(|p| p.dead) {
                                self.send_keys(rest.to_vec());
                                break;
                            }
                            let (key, used) = keys::decode(rest);
                            rest = &rest[used.clamp(1, rest.len())..];
                            match key {
                                Key::Char('r') | Key::Enter => self.reconnect(spawn),
                                Key::Char('x') | Key::Char('q') => {
                                    self.run(Action::ClosePane, spawn, &mut fx)
                                }
                                _ => {}
                            }
                            continue;
                        }
                        let (key, used) = keys::decode(rest);
                        rest = &rest[used.clamp(1, rest.len())..];
                        self.key(key, spawn, &mut fx);
                    }
                }
                Token::Paste(data) => match &mut self.ui {
                    Ui::Normal => {
                        if let Some(bytes) = self.focused().map(|p| p.term.paste(&data)) {
                            self.send_keys(bytes);
                        }
                    }
                    Ui::Prompt(_, text) => {
                        let room = MAX_NAME.saturating_sub(text.chars().count());
                        text.extend(
                            String::from_utf8_lossy(&data)
                                .chars()
                                .filter(|c| !c.is_control())
                                .take(room),
                        );
                    }
                    _ => {}
                },
                Token::PasteTooLarge => {
                    self.message = Some("a paste larger than 16 MB was refused".into())
                }
                Token::Mouse(m) => self.mouse(m, spawn, &mut fx),
            }
        }
        let after = self.focused().map(|p| p.id);
        if after != before {
            if let Some(id) = after
                && self.history.get(self.position) != Some(&id)
            {
                if let Some(previous) = before {
                    self.remember(previous);
                }
                self.remember(id);
            }
            self.cancel_clipboard();
            self.resize_visible();
        }
        fx
    }

    pub(super) fn key(&mut self, key: Key, spawn: Spawn, fx: &mut Vec<Effect>) {
        self.message = None;
        if self.awaiting_key {
            self.awaiting_key = false;
            match key {
                Key::Ctrl(c) if c == self.config.prefix => {
                    self.send_keys(vec![self.config.prefix_byte()])
                }
                Key::Char(d @ '1'..='9') => {
                    let n = d as usize - '1' as usize;
                    if let Some(w) = self
                        .workspaces
                        .get_mut(self.ws)
                        .filter(|w| n < w.tabs.len())
                    {
                        w.active = n;
                    }
                }
                _ => match self.config.action(key) {
                    Some(a) => self.run(a, spawn, fx),
                    None => {
                        self.message = Some(format!(
                            "{} is not bound; prefix ? lists the keys",
                            keys::name(key)
                        ))
                    }
                },
            }
            return;
        }
        match std::mem::replace(&mut self.ui, Ui::Normal) {
            Ui::Normal => {}
            Ui::Help {
                mut query,
                mut offset,
            } => {
                match key {
                    Key::Up => offset = offset.saturating_sub(1),
                    Key::Down => {
                        offset = (offset + 1)
                            .min(self.help_lines(query.as_deref()).len().saturating_sub(1))
                    }
                    Key::Char('/') if query.is_none() => {
                        query = Some(String::new());
                        offset = 0;
                    }
                    Key::Backspace if query.is_some() => {
                        if let Some(q) = &mut query {
                            q.pop();
                        }
                        offset = 0;
                    }
                    Key::Char(c) if query.is_some() => {
                        if let Some(q) = &mut query
                            && q.len() < MAX_NAME
                        {
                            q.push(c);
                        }
                        offset = 0;
                    }
                    _ => return,
                }
                self.ui = Ui::Help { query, offset };
            }
            Ui::ThemePicker(sel) => {
                let count = crate::config::PRESETS.len();
                match key {
                    Key::Up | Key::Char('k') => {
                        self.ui = Ui::ThemePicker((sel + count - 1) % count)
                    }
                    Key::Down | Key::Char('j') => self.ui = Ui::ThemePicker((sel + 1) % count),
                    Key::Enter => fx.push(Effect::SaveTheme(sel)),
                    Key::Esc => {}
                    _ => self.ui = Ui::ThemePicker(sel),
                }
            }
            Ui::Fleets {
                mut filter,
                mut sel,
            } => {
                let fleets = self.fleets(&filter);
                match key {
                    Key::Esc | Key::Ctrl('c') => return,
                    Key::Enter => {
                        if let Some((id, _)) = fleets.get(sel) {
                            self.cluster_menu((*id).to_owned(), self.area().x, 2, spawn);
                        } else if fleets.is_empty() && filter.is_empty() {
                            self.setup_tab("+ Add cluster", spawn);
                        }
                        return;
                    }
                    key => picker_key(key, &mut filter, &mut sel, fleets.len()),
                }
                self.ui = Ui::Fleets { filter, sel };
            }
            Ui::Menu { x, y, items, sel } => {
                if let Key::Char(c) = key
                    && let Some(item) = items.iter().find(|item| {
                        matches!(item, MenuItem::Fleet(_, label) if label.starts_with(c) && label.as_bytes()[1] == b' ')
                    })
                {
                    self.select_menu(item, spawn, fx);
                    return;
                }
                let last = items.len().saturating_sub(1);
                let sel = match key {
                    Key::Up | Key::Char('k') => sel.saturating_sub(1),
                    Key::Down | Key::Char('j') => (sel + 1).min(last),
                    Key::Enter => {
                        if let Some(a) = items.get(sel) {
                            self.select_menu(a, spawn, fx);
                        }
                        return;
                    }
                    _ => return,
                };
                self.ui = Ui::Menu { x, y, items, sel };
            }
            Ui::OpenLink(url) => {
                if matches!(key, Key::Char('y') | Key::Char('Y')) {
                    fx.push(Effect::OpenLink(url));
                }
            }
            Ui::Matches {
                query,
                pending,
                hits,
                mut sel,
            } => {
                match key {
                    Key::Up | Key::Char('N') => sel = sel.saturating_sub(1),
                    Key::Down | Key::Char('n') => sel = (sel + 1).min(hits.len().saturating_sub(1)),
                    Key::Enter => {
                        if let Some(&(id, line, col, _)) = hits.get(sel)
                            && let Some((wi, ti)) = self.locate(id)
                            && self.workspaces[wi].tabs[ti].pane(id).is_some_and(|p| {
                                Self::match_col(&p.term, line, &query) == Some(col)
                            })
                        {
                            self.go(wi, ti, id);
                            if let Some(p) = self.focused_mut()
                                && Self::match_col(&p.term, line, &query) == Some(col)
                            {
                                let c = Copy {
                                    line,
                                    col,
                                    query,
                                    anchor: None,
                                };
                                c.reveal(&mut p.term);
                                self.copy = c;
                                self.ui = Ui::Copy;
                                return;
                            }
                        }
                        self.message = Some("match unavailable".into());
                        return;
                    }
                    _ => return,
                }
                self.ui = Ui::Matches {
                    query,
                    pending,
                    hits,
                    sel,
                };
            }
            Ui::Goto {
                mut filter,
                mut sel,
            } => {
                if matches!(key, Key::Enter | Key::Ctrl('w'))
                    && let Some(q) = filter.strip_prefix('/').filter(|q| !q.is_empty())
                {
                    let pending = self
                        .workspaces
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| key == Key::Enter || *i == self.ws)
                        .flat_map(|(_, w)| &w.tabs)
                        .flat_map(|t| &t.panes)
                        .map(|p| (p.id, i32::from(p.term.size().1) - 1))
                        .collect();
                    self.ui = Ui::Matches {
                        query: q.into(),
                        pending,
                        hits: vec![],
                        sel: 0,
                    };
                    return;
                }
                let count = if let Some(q) = filter.strip_prefix('>') {
                    let entries = self.commands(q);
                    if key == Key::Enter {
                        if let Some((action, _)) = entries.get(sel) {
                            self.run(*action, spawn, fx);
                        }
                        return;
                    }
                    entries.len()
                } else {
                    let entries = self.goto_entries(&filter);
                    if key == Key::Enter {
                        if let Some((_, (wi, ti, id))) = entries.get(sel) {
                            self.go(*wi, *ti, *id);
                        }
                        return;
                    }
                    entries.len()
                };
                if matches!(key, Key::Esc | Key::Ctrl('c')) {
                    return;
                }
                picker_key(key, &mut filter, &mut sel, count);
                self.ui = Ui::Goto { filter, sel };
            }
            Ui::Hosts {
                all,
                mut selected,
                mut details,
                mut filter,
                mut sel,
            } => {
                let shown: Vec<_> = all
                    .iter()
                    .filter(|h| self.host_matches(h, &filter))
                    .collect();
                match key {
                    Key::Esc | Key::Ctrl('c') => return,
                    Key::Ctrl('d') => details = !details,
                    Key::Tab => {
                        if let Some(h) = shown.get(sel) {
                            if selected.contains(h) {
                                selected.retain(|v| v != *h)
                            } else if selected.len() < 64 {
                                selected.push(h.to_string())
                            }
                        }
                    }
                    Key::Enter | Key::Ctrl('g' | 'v' | 't') if !selected.is_empty() => {
                        let layout = match key {
                            Key::Ctrl('g') => "grid",
                            Key::Ctrl('t') => "horizontal",
                            Key::Ctrl('v') => "vertical",
                            _ => "tabs",
                        };
                        match crate::inventory::tabs(&selected, layout)
                            .and_then(|tabs| self.add_workspace("fleet", &tabs, false, spawn))
                        {
                            Ok(_) => return,
                            Err(e) => self.message = Some(e),
                        }
                    }
                    Key::Enter | Key::Ctrl('o') => {
                        if let Some(host) = shown.get(sel) {
                            if key == Key::Enter {
                                self.open_host(host.to_string(), spawn);
                            } else {
                                let id = self
                                    .workspaces
                                    .iter()
                                    .flat_map(|w| &w.tabs)
                                    .flat_map(|t| &t.panes)
                                    .find(|p| !p.dead && p.host.as_ref() == Some(*host))
                                    .map(|p| p.id);
                                if let Some(id) = id
                                    && let Some((wi, ti)) = self.locate(id)
                                {
                                    self.go(wi, ti, id);
                                } else {
                                    self.message = Some("no open SSH pane for this host".into());
                                }
                            }
                        }
                        return;
                    }
                    Key::Char(c) if c.is_control() || filter.len() >= MAX_NAME => {}
                    key => picker_key(key, &mut filter, &mut sel, shown.len()),
                }
                self.ui = Ui::Hosts {
                    all,
                    filter,
                    sel,
                    selected,
                    details,
                };
            }
            Ui::Resize => {
                let dir = match key {
                    Key::Char('h') | Key::Left => Some(Dir::Left),
                    Key::Char('l') | Key::Right => Some(Dir::Right),
                    Key::Char('k') | Key::Up => Some(Dir::Up),
                    Key::Char('j') | Key::Down => Some(Dir::Down),
                    _ => None,
                };
                if let Some(dir) = dir {
                    if let Some(t) = self.tab_mut() {
                        t.tree.resize(t.focus, dir, RESIZE_STEP);
                    }
                    self.relayout();
                    self.ui = Ui::Resize;
                }
            }
            Ui::Copy => {
                let mut copy = std::mem::take(&mut self.copy);
                let outcome = self
                    .focused_mut()
                    .map_or(Outcome::Exit, |p| copy.key(&mut p.term, key));
                self.copy = copy;
                self.ui = Ui::Copy;
                match outcome {
                    Outcome::Stay => {}
                    Outcome::Exit => self.ui = Ui::Normal,
                    Outcome::NotFound => self.message = Some("no match".into()),
                    Outcome::AskSearch => self.ui = Ui::Prompt(Prompt::Search, String::new()),
                    Outcome::Yank(text) => {
                        self.ui = Ui::Normal;
                        self.message = Some(format!("copied {} characters", text.chars().count()));
                        fx.push(Effect::Copy(text));
                    }
                }
            }
            Ui::Prompt(kind, mut text) => match key {
                Key::Enter => self.submit(kind, &text, spawn),
                Key::Esc | Key::Ctrl('c') if kind == Prompt::Search => self.ui = Ui::Copy,
                Key::Esc | Key::Ctrl('c') => {}
                other => {
                    match other {
                        Key::Backspace => {
                            text.pop();
                        }
                        Key::Char(c) if text.chars().count() < MAX_NAME => text.push(c),
                        _ => {}
                    }
                    self.ui = Ui::Prompt(kind, text);
                }
            },
            Ui::Picker(sel) => {
                let last = self.workspaces.len().saturating_sub(1);
                match key {
                    Key::Enter => self.ws = sel.min(last),
                    Key::Esc | Key::Char('q') | Key::Ctrl('c') => {}
                    Key::Up | Key::Char('k') => self.ui = Ui::Picker(sel.saturating_sub(1)),
                    Key::Down | Key::Char('j') => self.ui = Ui::Picker((sel + 1).min(last)),
                    Key::Char(d @ '1'..='9') if (d as usize - '1' as usize) <= last => {
                        self.ws = d as usize - '1' as usize
                    }
                    _ => self.ui = Ui::Picker(sel),
                }
            }
        }
    }

    fn submit(&mut self, kind: Prompt, text: &str, spawn: Spawn) {
        let name = clean_label(text).trim().to_string();
        match kind {
            Prompt::Search => {
                self.ui = Ui::Copy;
                let mut copy = std::mem::take(&mut self.copy);
                copy.query = clean_label(text);
                if !self
                    .focused_mut()
                    .is_some_and(|p| copy.search(&mut p.term, false))
                {
                    self.message = Some("no match".into());
                }
                self.copy = copy;
            }
            Prompt::RenameTab => {
                if let Some(t) = self.tab_mut() {
                    t.name = (!name.is_empty()).then_some(name);
                }
            }
            Prompt::RenamePane => {
                if let Some(p) = self.focused_mut() {
                    p.name = (!name.is_empty()).then_some(name);
                    p.snapshot = false;
                }
            }
            Prompt::RenameWorkspace => {
                if let Some(w) = self
                    .workspaces
                    .get_mut(self.ws)
                    .filter(|_| !name.is_empty())
                {
                    w.name = name;
                }
            }
            Prompt::NewWorkspace => self.new_workspace(name, spawn),
        }
    }
}
