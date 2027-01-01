use super::tab::short_title;
use super::*;

impl State {
    /// Every pane as a line for the go-to picker, narrowed by a fuzzy filter (FR-25).
    pub fn goto_entries(&self, filter: &str) -> Vec<(String, (usize, usize, u64))> {
        let agents = filter.strip_prefix('@');
        let query = agents.unwrap_or(filter).trim();
        let (token, rest) = query.split_once(' ').unwrap_or((query, ""));
        let status = agents.and_then(|_| match token.to_ascii_lowercase().as_str() {
            "blocked" => Some(Status::Blocked),
            "working" => Some(Status::Working),
            "done" => Some(Status::Done),
            _ => None,
        });
        let compact = agents.is_some() && self.area().w < 44;
        let mut groups = [Vec::new(), Vec::new(), Vec::new()];
        for (wi, w) in self.workspaces.iter().enumerate() {
            for (ti, t) in w.tabs.iter().enumerate() {
                for p in &t.panes {
                    let group = if agents.is_some() {
                        if p.dead || status.is_some_and(|wanted| wanted != p.status) {
                            continue;
                        }
                        match p.status {
                            Status::Unknown => continue,
                            Status::Blocked => 0,
                            Status::Working => 1,
                            Status::Done => 2,
                        }
                    } else {
                        0
                    };
                    let pane = match (&p.name, &p.host) {
                        (Some(n), _) => n.clone(),
                        (None, Some(h)) => h.clone(),
                        (None, None) if p.title.is_empty() => "shell".into(),
                        (None, None) => short_title(&p.title),
                    };
                    let line = if t.panes.len() > 1
                        || (agents.is_some() && t.name.is_some() && p.name.is_some())
                    {
                        format!("{} / {} {} / {pane}", w.name, ti + 1, t.label())
                    } else {
                        format!("{} / {} {}", w.name, ti + 1, t.label())
                    };
                    if agents.is_some()
                        && !fuzzy(if status.is_some() { rest.trim() } else { query }, &line)
                    {
                        continue;
                    }
                    let line = if p.status == Status::Unknown {
                        line
                    } else {
                        let age = p.status_since.elapsed().as_secs();
                        if compact {
                            let state = ["WAIT", "RUN", "DONE"][group];
                            format!("{state} {}m #{} {pane} / {}", age / 60, ti + 1, w.name)
                        } else {
                            format!("[{:?} {}m{:02}s] {line}", p.status, age / 60, age % 60)
                        }
                    };
                    if agents.is_some() || fuzzy(filter, &line) {
                        groups[group].push((line, (wi, ti, p.id)));
                    }
                }
            }
        }
        let [mut first, working, done] = groups;
        first.extend(working);
        first.extend(done);
        first
    }

    // Runtime IDs only. Never replay keys or retain command text.
    pub(super) fn remember(&mut self, id: u64) {
        if self.history.get(self.position) == Some(&id) {
            return;
        }
        self.history.truncate(self.position + 1);
        if self.history.len() == 32 {
            self.history.pop_front();
        }
        self.history.push_back(id);
        self.position = self.history.len() - 1;
    }

    pub(super) fn navigate(&mut self, forward: bool) {
        if let Some(id) = self.focused().map(|p| p.id) {
            self.remember(id);
        }
        let mut i = self.position;
        while let Some(next) = i.checked_add_signed(if forward { 1 } else { -1 }) {
            let Some(&id) = self.history.get(next) else {
                break;
            };
            i = next;
            if self.history.get(self.position) != Some(&id)
                && let Some((wi, ti)) = self.locate(id)
                && self.workspaces[wi].tabs[ti]
                    .pane(id)
                    .is_some_and(|p| !p.dead)
            {
                self.position = i;
                self.go(wi, ti, id);
                return;
            }
        }
        self.message = Some("end of pane history".into());
    }

    pub(super) fn go(&mut self, wi: usize, ti: usize, id: u64) {
        let Some(t) = self
            .workspaces
            .get_mut(wi)
            .and_then(|w| w.tabs.get_mut(ti))
            .filter(|t| t.pane(id).is_some())
        else {
            return;
        };
        t.zoom = t.zoom && t.focus == id;
        t.focus = id;
        self.ws = wi;
        self.workspaces[wi].active = ti;
        self.relayout();
    }

    pub(super) fn match_col(p: &Pane, line: i32, q: &str) -> Option<usize> {
        let row = p.line_text(line);
        let text: String = row.iter().filter(|&&c| c != '\0').collect();
        let offset = text.find(q)?;
        row.iter()
            .enumerate()
            .filter(|(_, c)| **c != '\0')
            .nth(text[..offset].chars().count())
            .map(|(i, _)| i)
    }

    // One bounded batch per client iteration. Esc discards the entire search.
    pub fn search_step(&mut self) -> bool {
        let Ui::Matches {
            query,
            pending,
            hits,
            ..
        } = &mut self.ui
        else {
            return false;
        };
        let start = Instant::now();
        // Rotate after a hit or a short slice so one noisy pane cannot fill the list.
        for _ in 0..256 {
            if start.elapsed() >= Duration::from_micros(450) {
                break;
            }
            let Some((id, mut line)) = pending.pop_front() else {
                break;
            };
            let Some((w, t, p)) = self
                .workspaces
                .iter()
                .find_map(|w| w.tabs.iter().find_map(|t| t.pane(id).map(|p| (w, t, p))))
            else {
                continue;
            };
            let bottom = -(p.term.history() as i32);
            for _ in 0..32 {
                if line < bottom {
                    break;
                }
                let row = line;
                line -= 1;
                if let Some(col) = Self::match_col(&p.term, row, query) {
                    hits.push((
                        id,
                        row,
                        col,
                        format!("pane {id} · line {row} / {} / {}", w.name, t.label()),
                    ));
                    break;
                }
                if start.elapsed() >= Duration::from_micros(450) {
                    break;
                }
            }
            if hits.len() >= 100 {
                pending.clear();
                break;
            }
            if line >= bottom {
                pending.push_back((id, line));
            }
        }
        !pending.is_empty()
    }

    pub(super) fn jump_blocked(&mut self) {
        let here = (
            self.ws,
            self.workspaces.get(self.ws).map_or(0, |w| w.active),
            self.tab().map_or(0, |t| t.focus),
        );
        let mut all = Vec::new();
        for (wi, w) in self.workspaces.iter().enumerate() {
            for (ti, t) in w.tabs.iter().enumerate() {
                all.extend(
                    t.panes
                        .iter()
                        .map(|p| ((wi, ti, p.id), p.status == Status::Blocked)),
                );
            }
        }
        let at = all.iter().position(|(k, _)| *k == here).unwrap_or(0);
        let next = (1..=all.len())
            .map(|i| all[(at + i) % all.len()])
            .find(|(_, blocked)| *blocked);
        match next {
            Some(((wi, ti, id), _)) => {
                self.ws = wi;
                self.workspaces[wi].active = ti;
                let t = &mut self.workspaces[wi].tabs[ti];
                t.zoom = t.zoom && t.focus == id;
                t.focus = id;
                self.relayout();
            }
            None => self.message = Some("no session is waiting for you".into()),
        }
    }

    pub fn commands(&self, q: &str) -> Vec<(Action, String)> {
        ACTIONS
            .iter()
            .filter_map(|&(a, name, _, desc)| {
                // Sensitive actions require the explicit binding, never a fuzzy match.
                if matches!(
                    a,
                    Action::ClosePane
                        | Action::CloseWorkspace
                        | Action::CloseTab
                        | Action::AcceptClipboard
                ) {
                    return None;
                }
                let key = self.config.keys.iter().find(|(_, b)| *b == a)?.0;
                (fuzzy(q, name) || fuzzy(q, desc)).then(|| {
                    (
                        a,
                        format!("ctrl+{} {:<10} {desc}", self.config.prefix, keys::name(key)),
                    )
                })
            })
            .collect()
    }

    pub fn help_lines(&self, query: Option<&str>) -> Vec<String> {
        let prefix = format!("ctrl+{}", self.config.prefix);
        let mut lines: Vec<String> = ACTIONS
            .iter()
            .filter_map(|(a, _, _, text)| {
                self.config
                    .keys
                    .iter()
                    .find(|(_, b)| b == a)
                    .map(|(k, _)| format!("{prefix} {:<10} {text}", keys::name(*k)))
            })
            .collect();
        lines.push(format!("{prefix} {:<10} switch to tab 1 to 9", "1-9"));
        lines.push("shift+pageup, shift+pagedown  scroll a page".into());
        lines.push("shift+home, shift+end  scroll to the top or bottom".into());
        lines.push(format!(
            "{prefix} {:<10} send {prefix} to the program",
            prefix
        ));
        if let Some(q) = query {
            lines.retain(|l| fuzzy(q, l));
        }
        lines
    }
}
