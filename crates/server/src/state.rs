//! Workspaces, tabs and what each key does. No sockets or threads here.

use crate::config::{ACTIONS, Action, Config};
use crate::copy::{Copy, Outcome};
use crate::input::{Mouse, Token};
use crate::keys::{self, Key};
use muster_proto::mode;
use muster_term::{Notes, Palette, Pane, clean_label};
use rustix::process::{Pid, Signal};
use rustix::termios::{Winsize, tcgetpgrp, tcsetwinsize};
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::mpsc::SyncSender;

const MAX_NAME: usize = 64;
const MAX_TABS: usize = 64;
const WHEEL_LINES: i32 = 3;

pub struct PaneRt {
    pub id: u64,
    pub term: Pane,
    pub master: OwnedFd,
    pub input: SyncSender<Vec<u8>>,
    pub title: String,
    pub pid: u32,
}

impl PaneRt {
    pub fn resize(&mut self, cols: u16, rows: u16) {
        if self.term.size() != (cols, rows) {
            self.term.resize(cols, rows);
            let _ = tcsetwinsize(
                &self.master,
                Winsize {
                    ws_row: rows,
                    ws_col: cols,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                },
            );
        }
    }

    fn hang_up(&self) {
        if let Ok(group) = tcgetpgrp(&self.master) {
            let _ = rustix::process::kill_process_group(group, Signal::HUP);
        }
        if let Some(pid) = Pid::from_raw(self.pid as i32) {
            let _ = rustix::process::kill_process(pid, Signal::HUP);
        }
    }

    /// Working directory of whatever runs in the foreground (TR-8).
    fn cwd(&self) -> Option<PathBuf> {
        let front = tcgetpgrp(&self.master)
            .ok()
            .map(|p| p.as_raw_nonzero().get() as u32);
        [front, Some(self.pid)]
            .into_iter()
            .flatten()
            .find_map(|pid| std::fs::read_link(format!("/proc/{pid}/cwd")).ok())
            .filter(|p| p.is_dir())
    }
}

pub struct Tab {
    pub name: Option<String>,
    pub pane: PaneRt,
}

impl Tab {
    pub fn label(&self) -> String {
        match &self.name {
            Some(n) => n.clone(),
            None if self.pane.title.is_empty() => "shell".into(),
            None => short_title(&self.pane.title),
        }
    }
}

/// Shells set titles like `user@host: ~/src/app`; the last folder is what tells tabs apart.
fn short_title(title: &str) -> String {
    match title.split_once(": ") {
        Some((who, path)) if who.contains('@') && !who.contains(' ') => {
            let last = path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(path);
            if last.is_empty() {
                path.to_string()
            } else {
                last.to_string()
            }
        }
        _ => title.to_string(),
    }
}

pub struct Workspace {
    pub name: String,
    pub tabs: Vec<Tab>,
    pub active: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    RenameTab,
    RenameWorkspace,
    NewWorkspace,
    Search,
}

impl Prompt {
    pub fn label(self) -> &'static str {
        match self {
            Prompt::RenameTab => "rename tab",
            Prompt::RenameWorkspace => "rename workspace",
            Prompt::NewWorkspace => "new workspace",
            Prompt::Search => "search",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ui {
    Normal,
    Prompt(Prompt, String),
    Help,
    Picker(usize),
    Copy,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Detach,
    Stop,
    Reload,
    Copy(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideRow {
    Workspace(usize),
    Tab(usize, usize),
}

pub type Spawn<'a> = &'a mut dyn FnMut(&State, Option<PathBuf>) -> io::Result<PaneRt>;

pub struct State {
    pub workspaces: Vec<Workspace>,
    pub ws: usize,
    pub ui: Ui,
    pub sidebar: bool,
    pub message: Option<String>,
    pub size: (u16, u16),
    pub config: Config,
    pub awaiting_key: bool,
    pub kitty: bool,
    pub palette: Palette,
    pub env: Vec<(String, String)>,
    pub copy: Copy,
}

impl State {
    pub fn new(config: Config) -> Self {
        State {
            workspaces: Vec::new(),
            ws: 0,
            ui: Ui::Normal,
            sidebar: config.sidebar,
            message: None,
            size: (80, 24),
            config,
            awaiting_key: false,
            kitty: false,
            palette: Palette::default(),
            env: Vec::new(),
            copy: Copy::default(),
        }
    }

    /// Left edge, width and height of the pane area.
    pub fn area(&self) -> (u16, u16, u16) {
        let (w, h) = self.size;
        let x = if self.sidebar && w >= self.config.sidebar_width + 20 {
            self.config.sidebar_width
        } else {
            0
        };
        (x, (w - x).max(1), h.saturating_sub(1).max(1))
    }

    pub fn relayout(&mut self) {
        let (_, cols, rows) = self.area();
        for tab in self.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()) {
            tab.pane.resize(cols, rows);
        }
    }

    pub fn apply_config(&mut self, config: Config) {
        self.sidebar = config.sidebar;
        self.config = config;
        self.relayout();
    }

    pub fn focused(&self) -> Option<&PaneRt> {
        let w = self.workspaces.get(self.ws)?;
        w.tabs.get(w.active).map(|t| &t.pane)
    }

    pub fn focused_mut(&mut self) -> Option<&mut PaneRt> {
        let w = self.workspaces.get_mut(self.ws)?;
        w.tabs.get_mut(w.active).map(|t| &mut t.pane)
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut PaneRt> {
        self.workspaces
            .iter_mut()
            .flat_map(|w| w.tabs.iter_mut())
            .map(|t| &mut t.pane)
            .find(|p| p.id == id)
    }

    pub fn sidebar_rows(&self) -> Vec<SideRow> {
        let mut rows = Vec::new();
        for (wi, w) in self.workspaces.iter().enumerate() {
            rows.push(SideRow::Workspace(wi));
            rows.extend((0..w.tabs.len()).map(|ti| SideRow::Tab(wi, ti)));
        }
        rows
    }

    pub fn listing(&self) -> String {
        let mut out = String::new();
        for (wi, w) in self.workspaces.iter().enumerate() {
            out.push_str(&format!(
                "{}{}\n",
                w.name,
                if wi == self.ws { " (current)" } else { "" }
            ));
            for (ti, t) in w.tabs.iter().enumerate() {
                out.push_str(&format!(
                    "  {} {}{}\n",
                    ti + 1,
                    t.label(),
                    if ti == w.active { " *" } else { "" }
                ));
            }
        }
        out
    }

    /// Opens the first workspace when a client attaches to an empty server.
    pub fn ensure_first(&mut self, spawn: Spawn) -> io::Result<()> {
        if self.workspaces.is_empty() {
            let pane = spawn(self, None)?;
            self.workspaces.push(Workspace {
                name: "main".into(),
                tabs: vec![Tab { name: None, pane }],
                active: 0,
            });
            self.ws = 0;
        }
        Ok(())
    }

    /// Records what a pane asked for. Returns text to copy if the pane may write the clipboard (SR-8).
    pub fn note(&mut self, id: u64, notes: Notes) -> Option<String> {
        let allow = self.config.osc52_write;
        let pane = self.pane_mut(id)?;
        if let Some(t) = notes.title {
            pane.title = t;
        }
        notes.copy.filter(|_| allow)
    }

    /// Forgets a pane whose program ended. True when nothing is left to run.
    pub fn remove_pane(&mut self, id: u64) -> bool {
        let found = self.workspaces.iter().enumerate().find_map(|(wi, w)| {
            w.tabs
                .iter()
                .position(|t| t.pane.id == id)
                .map(|ti| (wi, ti))
        });
        if let Some((wi, ti)) = found {
            self.drop_tab(wi, ti);
        }
        self.workspaces.is_empty()
    }

    fn drop_tab(&mut self, wi: usize, ti: usize) -> Tab {
        // A prompt or copy cursor that belonged to the closing pane must not act on its neighbour.
        if wi == self.ws && self.workspaces[wi].active == ti {
            self.ui = Ui::Normal;
            self.copy = Copy::default();
            self.awaiting_key = false;
        }
        let w = &mut self.workspaces[wi];
        let tab = w.tabs.remove(ti);
        if w.active > ti || w.active >= w.tabs.len() {
            w.active = w.active.saturating_sub(1);
        }
        if w.tabs.is_empty() {
            self.workspaces.remove(wi);
            if self.ws > wi || self.ws >= self.workspaces.len() {
                self.ws = self.ws.saturating_sub(1);
            }
            if matches!(self.ui, Ui::Picker(_)) {
                self.ui = Ui::Normal;
            }
        }
        tab
    }

    fn send_keys(&mut self, bytes: Vec<u8>) {
        let Some(p) = self.focused_mut() else { return };
        if p.term.offset() > 0 {
            p.term.scroll_bottom();
        }
        if p.input.try_send(bytes).is_err() {
            self.message = Some("input dropped: the program is not reading".into());
        }
    }

    pub fn on_tokens(&mut self, tokens: Vec<Token>, spawn: Spawn) -> Vec<Effect> {
        let mut fx = Vec::new();
        for t in tokens {
            match t {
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
                            self.send_keys(rest.to_vec());
                            break;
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
                Token::Mouse(m) => self.mouse(m),
            }
        }
        fx
    }

    fn key(&mut self, key: Key, spawn: Spawn, fx: &mut Vec<Effect>) {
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
            Ui::Normal | Ui::Help => {}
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
                if let Some(t) = self
                    .workspaces
                    .get_mut(self.ws)
                    .and_then(|w| w.tabs.get_mut(w.active))
                {
                    t.name = (!name.is_empty()).then_some(name);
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
            Prompt::NewWorkspace => match spawn(self, None) {
                Ok(pane) => {
                    let name = if name.is_empty() {
                        format!("ws {}", self.workspaces.len() + 1)
                    } else {
                        name
                    };
                    self.workspaces.push(Workspace {
                        name,
                        tabs: vec![Tab { name: None, pane }],
                        active: 0,
                    });
                    self.ws = self.workspaces.len() - 1;
                }
                Err(e) => self.message = Some(format!("cannot start a shell: {e}")),
            },
        }
    }

    fn run(&mut self, action: Action, spawn: Spawn, fx: &mut Vec<Effect>) {
        let wi = self.ws;
        let Some((count, active)) = self.workspaces.get(wi).map(|w| (w.tabs.len(), w.active))
        else {
            return;
        };
        match action {
            Action::Detach => fx.push(Effect::Detach),
            Action::ReloadConfig => fx.push(Effect::Reload),
            Action::Help => self.ui = Ui::Help,
            Action::WorkspacePicker => self.ui = Ui::Picker(wi),
            Action::NewWorkspace => self.ui = Ui::Prompt(Prompt::NewWorkspace, String::new()),
            Action::RenameWorkspace => {
                self.ui = Ui::Prompt(Prompt::RenameWorkspace, self.workspaces[wi].name.clone())
            }
            Action::RenameTab => {
                self.ui = Ui::Prompt(
                    Prompt::RenameTab,
                    self.workspaces[wi].tabs[active]
                        .name
                        .clone()
                        .unwrap_or_default(),
                )
            }
            Action::NextTab => self.workspaces[wi].active = (active + 1) % count,
            Action::PrevTab => self.workspaces[wi].active = (active + count - 1) % count,
            Action::MoveTabLeft | Action::MoveTabRight => {
                let to = if action == Action::MoveTabLeft {
                    active.checked_sub(1)
                } else {
                    Some(active + 1).filter(|t| *t < count)
                };
                if let Some(to) = to {
                    self.workspaces[wi].tabs.swap(active, to);
                    self.workspaces[wi].active = to;
                }
            }
            Action::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                self.relayout();
            }
            Action::NewTab if count >= MAX_TABS => {
                self.message = Some(format!("a workspace holds at most {MAX_TABS} tabs"))
            }
            Action::NewTab => {
                let cwd = self.focused().and_then(PaneRt::cwd);
                match spawn(self, cwd) {
                    Ok(pane) => {
                        let w = &mut self.workspaces[wi];
                        w.tabs.insert(active + 1, Tab { name: None, pane });
                        w.active = active + 1;
                    }
                    Err(e) => self.message = Some(format!("cannot start a shell: {e}")),
                }
            }
            Action::CloseTab => {
                self.drop_tab(wi, active).pane.hang_up();
            }
            Action::CloseWorkspace => {
                for _ in 0..count {
                    self.drop_tab(wi, 0).pane.hang_up();
                }
            }
            Action::CopyMode => {
                if let Some(p) = self.focused() {
                    self.copy = Copy::start(&p.term);
                    self.ui = Ui::Copy;
                }
            }
        }
        if self.workspaces.is_empty() {
            fx.push(Effect::Stop);
        }
    }

    fn mouse(&mut self, m: Mouse) {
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
        if self.ui != Ui::Normal {
            return;
        }
        let (x0, cols, rows) = self.area();
        if m.x < x0 {
            if !m.release && m.button == 0 {
                match self.sidebar_rows().get(m.y as usize) {
                    Some(SideRow::Workspace(w)) => self.ws = *w,
                    Some(SideRow::Tab(w, t)) => {
                        self.ws = *w;
                        self.workspaces[*w].active = *t;
                    }
                    None => {}
                }
            }
            return;
        }
        if m.y >= rows || m.x >= x0 + cols {
            return;
        }
        let Some(p) = self.focused_mut() else { return };
        let modes = p.term.modes();
        let wants = modes & (mode::MOUSE_CLICK | mode::MOUSE_DRAG | mode::MOUSE_MOTION) != 0;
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
                    self.send_keys(arrow.repeat(WHEEL_LINES as usize));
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
        let (x, y) = (m.x - x0, m.y);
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

    pub fn help_lines(&self) -> Vec<String> {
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
        lines.push(format!(
            "{prefix} {:<10} send {prefix} to the program",
            prefix
        ));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, sync_channel};

    fn pane(id: u64, setup: &[u8]) -> (PaneRt, Receiver<Vec<u8>>) {
        let (input, rx) = sync_channel(64);
        let mut term = Pane::new(76, 29, 100);
        term.feed(setup);
        let master = OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
        (
            PaneRt {
                id,
                term,
                master,
                input,
                title: String::new(),
                pid: 0,
            },
            rx,
        )
    }

    fn state(setup: &[u8]) -> (State, Receiver<Vec<u8>>) {
        let mut s = State::new(Config::default());
        s.size = (100, 30);
        let (p, rx) = pane(1, setup);
        s.workspaces.push(Workspace {
            name: "main".into(),
            tabs: vec![Tab {
                name: None,
                pane: p,
            }],
            active: 0,
        });
        (s, rx)
    }

    fn click(s: &mut State, button: u16, x: u16, y: u16) {
        s.on_tokens(
            vec![Token::Mouse(Mouse {
                button,
                x,
                y,
                release: false,
            })],
            &mut |_, _| Err(io::Error::other("no")),
        );
    }

    #[test]
    fn tr_17_shell_titles_are_shortened_to_the_folder() {
        for (title, label) in [
            ("me@box: ~/src/app", "app"),
            ("me@box: ~", "~"),
            ("me@box: /", "/"),
            ("me@box: /srv/www/", "www"),
            ("✳ Claude Code", "✳ Claude Code"),
            ("vim: notes.txt", "vim: notes.txt"),
            ("a b@c: /x/y", "a b@c: /x/y"),
        ] {
            assert_eq!(short_title(title), label, "{title}");
        }
    }

    #[test]
    fn fr_08_mouse_is_moved_into_pane_coordinates() {
        let (mut s, rx) = state(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(s.area(), (24, 76, 29));
        click(&mut s, 0, 30, 5);
        assert_eq!(rx.try_recv().unwrap(), b"\x1b[<0;7;6M");
        let (mut s, rx) = state(b"\x1b[?1000h");
        click(&mut s, 0, 24, 0);
        assert_eq!(rx.try_recv().unwrap(), b"\x1b[M !!");
    }

    #[test]
    fn fr_08_mouse_outside_the_pane_or_unasked_for_is_not_sent() {
        let (mut s, rx) = state(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        for (button, x, y) in [
            (0, 100, 5),
            (0, 500, 5),
            (0, 30, 29),
            (0, 30, 400),
            (0, 3, 20),
            (35, 30, 5),
        ] {
            click(&mut s, button, x, y);
            assert!(rx.try_recv().is_err(), "{button} {x} {y}");
        }
        click(&mut s, 32, 30, 5);
        assert!(rx.try_recv().is_ok());
        let (mut s, rx) = state(b"");
        click(&mut s, 0, 30, 5);
        click(&mut s, 32, 30, 5);
        assert!(rx.try_recv().is_err());
        let (mut s, rx) = state(b"\x1b[?1003h\x1b[?1006h");
        click(&mut s, 35, 30, 5);
        assert_eq!(rx.try_recv().unwrap(), b"\x1b[<35;7;6M");
    }

    #[test]
    fn sr_04_a_prompt_does_not_carry_over_when_its_pane_closes() {
        let (mut s, _rx) = state(b"");
        let (second, _rx2) = pane(2, b"");
        s.workspaces[0].tabs.push(Tab {
            name: None,
            pane: second,
        });
        s.workspaces[0].active = 1;
        s.ui = Ui::Prompt(Prompt::RenameTab, "wrong".into());
        assert!(!s.remove_pane(2));
        assert_eq!(s.ui, Ui::Normal);
        s.on_tokens(vec![Token::Raw(b"\r".to_vec())], &mut |_, _| {
            Err(io::Error::other("no"))
        });
        assert_eq!(s.workspaces[0].tabs[0].name, None);

        s.ui = Ui::Copy;
        s.copy.anchor = Some((-5, 3));
        assert!(s.remove_pane(1));
        assert_eq!((s.ui.clone(), s.copy.anchor), (Ui::Normal, None));
    }

    #[test]
    fn sr_04_keys_reach_only_the_focused_pane() {
        let (mut s, rx1) = state(b"");
        let (second, rx2) = pane(2, b"");
        s.workspaces[0].tabs.push(Tab {
            name: None,
            pane: second,
        });
        s.on_tokens(
            vec![Token::Raw(b"one".to_vec()), Token::Paste(b"p".to_vec())],
            &mut |_, _| Err(io::Error::other("no")),
        );
        s.on_tokens(
            vec![Token::Prefix, Token::Raw(b"2two".to_vec())],
            &mut |_, _| Err(io::Error::other("no")),
        );
        assert_eq!(
            rx1.try_iter().collect::<Vec<_>>(),
            vec![b"one".to_vec(), b"p".to_vec()]
        );
        assert_eq!(rx2.try_iter().collect::<Vec<_>>(), vec![b"two".to_vec()]);
    }
}
