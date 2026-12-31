//! Workspaces, tabs, panes and what each key does. No sockets or threads here.

use crate::compose::TabHit;
use crate::config::{ACTIONS, Action, Config, MAX_SESSION_PANES, MAX_SPACES, TabSpec, quote};
use crate::copy::{Copy, Outcome};
use crate::input::{Mouse, Scroll, Token};
use crate::keys::{self, Key};
use crate::layout::{self, Border, Dir, MIN_H, MIN_W, Node, Rect};
use crate::queue;
use muster_proto::mode;
use muster_term::{Notes, Palette, Pane, Status, clean_label};
use rustix::process::{Pid, Signal};
use rustix::termios::{Winsize, tcgetpgrp, tcsetwinsize};
use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const SIDEBAR_MIN: u16 = 10;
/// The sidebar hides itself when it would leave panes fewer columns than this.
const PANES_MIN: u16 = 60;
const SIDEBAR_MAX: u16 = 60;

const MAX_NAME: usize = 64;
const MAX_TABS: usize = 64;
pub(crate) const MAX_PANES: usize = 16;
const WHEEL_LINES: i32 = 3;
const RESIZE_STEP: u16 = 50;
const ACTIVE_FOR: Duration = Duration::from_secs(3);

pub struct PaneRt {
    pub id: u64,
    pub term: Pane,
    pub master: OwnedFd,
    pub input: queue::Input,
    pub title: String,
    pub pid: u32,
    /// Cleared once the shell has been reaped, after which `pid` may belong to another process.
    pub alive: Arc<AtomicBool>,
    pub status: Status,
    pub status_since: Instant,
    /// Set for a pane that runs `ssh` to this host.
    pub host: Option<String>,
    /// The SSH program ended; the pane waits for reconnect or close (FR-18).
    pub dead: bool,
    /// Printed something recently while not shown (FR-15).
    pub active: bool,
    pub last_output: Instant,
    pub name: Option<String>,
    /// The last directory seen, for when the process cannot be asked.
    pub dir: Option<PathBuf>,
    /// Shows one finished cluster read (NS-35).
    pub snapshot: bool,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub cwd: Option<PathBuf>,
    pub host: Option<String>,
    /// A program to run instead of the shell, with its arguments.
    pub program: Option<Vec<String>>,
    /// A file to delete when the program ends.
    pub cleanup: Option<PathBuf>,
    /// Make the pane without starting anything; it waits for a reconnect (FR-3).
    pub dormant: bool,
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

    pub fn hang_up(&self) {
        if let Ok(group) = tcgetpgrp(&self.master) {
            let _ = rustix::process::kill_process_group(group, Signal::HUP);
        }
        if let Some(pid) = Pid::from_raw(self.pid as i32)
            .filter(|_| self.pid > 1 && self.alive.load(Ordering::SeqCst))
        {
            let _ = rustix::process::kill_process(pid, Signal::HUP);
        }
    }

    pub(crate) fn foreground(&self) -> Option<u32> {
        tcgetpgrp(&self.master)
            .ok()
            .map(|p| p.as_raw_nonzero().get() as u32)
            .filter(|&p| p > 1)
    }

    /// Working directory of whatever runs in the foreground (TR-8).
    /// Reads only `/proc`: looking at the directory itself could wait for a dead mount.
    pub(crate) fn cwd(&self) -> Option<PathBuf> {
        let link = |pid: &str, what: &str| std::fs::read_link(format!("/proc/{pid}/{what}")).ok();
        let own = link("self", "exe");
        [self.foreground(), Some(self.pid).filter(|p| *p > 1)]
            .into_iter()
            .flatten()
            .map(|pid| pid.to_string())
            // The pane helper has not reached its directory yet.
            .filter(|pid| own.is_none() || link(pid, "exe") != own)
            .find_map(|pid| link(&pid, "cwd"))
            .filter(|p| !p.to_string_lossy().ends_with(" (deleted)"))
            .or_else(|| self.dir.clone())
    }
}

pub struct Tab {
    pub name: Option<String>,
    pub panes: Vec<PaneRt>,
    pub tree: Node,
    pub focus: u64,
    pub zoom: bool,
    pub floating: bool,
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

impl Tab {
    pub fn new(pane: PaneRt) -> Tab {
        Tab {
            name: None,
            tree: Node::Leaf(pane.id),
            focus: pane.id,
            panes: vec![pane],
            zoom: false,
            floating: false,
        }
    }

    pub fn pane(&self, id: u64) -> Option<&PaneRt> {
        self.panes.iter().find(|p| p.id == id)
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut PaneRt> {
        self.panes.iter_mut().find(|p| p.id == id)
    }

    pub fn label(&self) -> String {
        match (&self.name, self.pane(self.focus)) {
            (Some(n), _) => n.clone(),
            (None, Some(PaneRt { name: Some(n), .. })) => n.clone(),
            (None, Some(PaneRt { host: Some(h), .. })) => h.clone(),
            (None, Some(p)) if !p.title.is_empty() => short_title(&p.title),
            _ => "shell".into(),
        }
    }

    pub fn status(&self) -> Status {
        let rank = |s: Status| match s {
            Status::Blocked => 3,
            Status::Working => 2,
            Status::Done => 1,
            Status::Unknown => 0,
        };
        self.panes
            .iter()
            .map(|p| p.status)
            .max_by_key(|s| rank(*s))
            .unwrap_or_default()
    }

    pub fn dead(&self) -> bool {
        self.panes.iter().any(|p| p.dead)
    }

    pub fn active(&self) -> bool {
        self.panes.iter().any(|p| p.active)
    }

    pub fn host(&self) -> Option<&str> {
        self.pane(self.focus).and_then(|p| p.host.as_deref())
    }

    /// Where each visible pane and border goes inside `area`.
    pub fn outer_rects(&self, area: Rect) -> (Vec<(u64, Rect)>, Vec<Border>) {
        let (mut panes, mut borders) = (Vec::new(), Vec::new());
        if self.zoom {
            let rect = if self.floating && area.w >= 32 && area.h >= 10 {
                let (dx, dy) = (area.w / 10, area.h / 8);
                Rect {
                    x: area.x + dx,
                    y: area.y + dy,
                    w: area.w - 2 * dx,
                    h: area.h - 2 * dy,
                }
            } else {
                area
            };
            panes.push((self.focus, rect));
        } else {
            self.tree.place(area, &mut panes, &mut borders);
        }
        (panes, borders)
    }

    pub fn place(&self, area: Rect) -> (Vec<(u64, Rect)>, Vec<Border>) {
        let (mut panes, borders) = self.outer_rects(area);
        for (id, r) in &mut panes {
            self.reserve_header(*id, r);
        }
        (panes, borders)
    }

    /// Reserve a row outside the PTY so identity labels never obscure output.
    pub fn reserve_header(&self, id: u64, r: &mut Rect) -> Option<&str> {
        let host = self.pane(id)?.host.as_deref()?;
        if r.h < 3 || !crate::inventory::qualified(host) {
            return None;
        }
        r.y += 1;
        r.h -= 1;
        Some(host)
    }

    fn relayout(&mut self, area: Rect) {
        for (id, r) in self.place(area).0 {
            if let Some(p) = self.pane_mut(id) {
                p.resize(r.w, r.h);
            }
        }
    }

    /// Takes a pane out of the tab. The tab is empty when this returns `None` for the tree.
    fn remove(&mut self, id: u64) -> Option<PaneRt> {
        let at = self.panes.iter().position(|p| p.id == id)?;
        let pane = self.panes.remove(at);
        let tree = std::mem::replace(&mut self.tree, Node::Leaf(0));
        self.tree = tree.remove(id).unwrap_or(Node::Leaf(0));
        if self.focus == id {
            self.focus = self
                .panes
                .get(at.min(self.panes.len().saturating_sub(1)))
                .map_or(0, |p| p.id);
            self.zoom = false;
        }
        Some(pane)
    }
}

/// True when the letters of `needle` appear in `hay` in order, ignoring case.
pub fn fuzzy(needle: &str, hay: &str) -> bool {
    let mut hay = hay.chars().flat_map(char::to_lowercase);
    needle
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .all(|n| hay.any(|h| h == n))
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
    RenamePane,
}

impl Prompt {
    pub fn label(self) -> &'static str {
        match self {
            Prompt::RenameTab => "rename tab",
            Prompt::RenameWorkspace => "rename workspace",
            Prompt::NewWorkspace => "new workspace",
            Prompt::Search => "search",
            Prompt::RenamePane => "rename pane",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ui {
    Normal,
    Prompt(Prompt, String),
    Help {
        query: Option<String>,
        offset: usize,
    },
    Fleets {
        filter: String,
        sel: usize,
    },
    Picker(usize),
    ThemePicker(usize),
    Copy,
    Resize,
    Hosts {
        all: Vec<String>,
        selected: Vec<String>,
        details: bool,
        filter: String,
        sel: usize,
    },
    Matches {
        query: String,
        pending: VecDeque<(u64, i32)>,
        hits: Vec<(u64, i32, usize, String)>,
        sel: usize,
    },
    Goto {
        filter: String,
        sel: usize,
    },
    /// Asks before opening this link (SR-11).
    OpenLink(String),
    /// The list a right click opens, with its top left corner.
    Menu {
        x: u16,
        y: u16,
        items: Vec<MenuItem>,
        sel: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Action(Action),
    Fleet(String, &'static str),
}
impl MenuItem {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Action(a) => menu_label(*a),
            Self::Fleet(_, label) => label,
        }
    }
}
const FLEET_MENU: &[&str] = &[
    "Cancel",
    "f Fleet dashboard",
    "h SSH health",
    "k Review host keys",
    "i Inventory",
    "g Open grid",
    "t Open tabs",
    "r Filter by role",
    "o Cluster explorer",
    "n Nodes",
    "p Pods",
    "c Operators",
    "e Events",
    "d Diagnostics",
    "b Runbooks",
    "a Test connections",
    "u Configure kube",
    "m Edit cluster",
    "x Remove cluster",
];

pub const TAB_MENU: &[Action] = &[
    Action::RenameTab,
    Action::MoveTabLeft,
    Action::MoveTabRight,
    Action::NewTab,
    Action::CloseTab,
    Action::DuplicateSsh,
];
pub const WORKSPACE_MENU: &[Action] = &[
    Action::RenameWorkspace,
    Action::NewTab,
    Action::NewWorkspace,
    Action::CloseWorkspace,
];
pub const MENU_WIDTH: u16 = 22;

pub fn menu_label(a: Action) -> &'static str {
    match a {
        Action::RenameTab => "Rename tab",
        Action::MoveTabLeft => "Move left",
        Action::MoveTabRight => "Move right",
        Action::NewTab => "New tab",
        Action::DuplicateSsh => "Duplicate SSH tab",
        Action::CloseTab => "Close tab",
        Action::RenameWorkspace => "Rename workspace",
        Action::NewWorkspace => "New workspace",
        Action::CloseWorkspace => "Close workspace",
        _ => "",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drag {
    Border(Vec<bool>),
    Sidebar,
    /// A text selection that started at this line and column of the focused pane.
    Select((i32, usize)),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Detach,
    Stop,
    Reload,
    SaveTheme(usize),
    Copy(String),
    EditScrollback,
    OpenLink(String),
    /// Read the SSH config, then call `show_hosts`.
    PickHost,
    Inspect(u64, u32),
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Noted {
    pub bell: bool,
    pub redraw: bool,
}

pub type Spawn<'a> = &'a mut dyn FnMut(&State, Launch) -> io::Result<PaneRt>;

pub struct State {
    pub workspaces: Vec<Workspace>,
    pub ws: usize,
    pub ui: Ui,
    pub sidebar: bool,
    pub show_fleet: bool,
    pub message: Option<String>,
    history: VecDeque<u64>,
    position: usize,
    last_completion: Option<Instant>,
    pending_clip: Option<(u64, Instant, String)>,
    pub size: (u16, u16),
    pub collapsed: std::collections::BTreeSet<String>,
    pub config: Config,
    pub awaiting_key: bool,
    pub kitty: bool,
    pub palette: Palette,
    pub env: Vec<(String, String)>,
    pub copy: Copy,
    pub drag: Option<Drag>,
    /// The tab last clicked and when, to tell a double click.
    last_click: Option<(usize, usize, Instant)>,
    pub selecting: bool,
    drag_at: (u16, u16),
}

impl State {
    pub fn new(config: Config) -> Self {
        State {
            workspaces: Vec::new(),
            ws: 0,
            ui: Ui::Normal,
            sidebar: config.sidebar,
            show_fleet: false,
            message: None,
            pending_clip: None,
            history: VecDeque::new(),
            position: 0,
            last_completion: None,
            size: (80, 24),
            collapsed: Default::default(),
            config,
            awaiting_key: false,
            kitty: false,
            palette: Palette::default(),
            env: Vec::new(),
            copy: Copy::default(),
            drag: None,
            last_click: None,
            selecting: false,
            drag_at: (0, 0),
        }
    }

    pub fn theme(&self) -> &crate::config::Theme {
        let index = match self.ui {
            Ui::ThemePicker(sel) => sel,
            _ => self.config.preset,
        };
        &self.config.themes[index]
    }

    pub fn area(&self) -> Rect {
        let (w, h) = (self.size.0.max(1), self.size.1.max(1));
        let x = if self.sidebar && w >= self.config.sidebar_width + PANES_MIN {
            self.config.sidebar_width
        } else {
            0
        };
        let y = u16::from(self.tabbar());
        Rect {
            x,
            y,
            w: (w - x).max(1),
            h: h.saturating_sub(y + u16::from(x > 0 && h >= 24)).max(1),
        }
    }

    pub fn fleet_rows(&self, area: Rect) -> Vec<(usize, &str)> {
        let mut rows = Vec::new();
        if !self.show_fleet || area.x < 12 {
            return rows;
        }
        let mut y = self
            .sidebar_agents(area)
            .last()
            .map_or(self.workspaces.len() + 5, |(y, _, _)| y + 4);
        let limit = usize::from(area.y + area.h);
        let mut last = "";
        for (id, m) in &self.config.inventory {
            if y >= limit {
                break;
            }
            if last != m.cluster {
                last = &m.cluster;
                rows.push((y, last));
                y += 1;
            }
            if !self.collapsed.contains(last) && y < limit {
                rows.push((y, id));
                y += 1
            }
        }
        for name in self
            .config
            .local_clusters
            .keys()
            .map(String::as_str)
            .chain(["+ Add cluster", "  Import inventory", "  Settings"])
        {
            if y >= limit {
                break;
            }
            rows.push((y, name));
            y += 1;
        }
        rows
    }

    /// Only show complete entries. Rendering and mouse hit testing share this order.
    pub fn sidebar_agents(&self, area: Rect) -> impl Iterator<Item = (usize, usize, &PaneRt)> {
        let start = self.workspaces.len() + 6;
        let bottom = usize::from(area.y + area.h);
        let capacity = if area.x >= 16 {
            (bottom + 1).saturating_sub(start) / 3
        } else {
            0
        };
        [Status::Blocked, Status::Working, Status::Done]
            .into_iter()
            .flat_map(move |status| {
                self.workspaces
                    .get(self.ws)
                    .into_iter()
                    .flat_map(|w| w.tabs.iter().enumerate())
                    .flat_map(move |(ti, tab)| {
                        tab.panes
                            .iter()
                            .filter(move |p| !p.dead && p.status == status)
                            .map(move |p| (ti, p))
                    })
            })
            .take(capacity)
            .enumerate()
            .map(move |(n, (ti, p))| (start + n * 3, ti, p))
    }

    /// The row of tabs above the panes; dropped when the screen is very short.
    pub fn tabbar(&self) -> bool {
        self.size.1 >= 6
    }

    pub fn relayout(&mut self) {
        let area = self.area();
        for tab in self.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()) {
            tab.relayout(area);
        }
        self.rebalance_history();
    }

    pub(crate) fn resize_visible(&mut self) {
        let area = self.area();
        if let Some(t) = self.tab_mut() {
            t.relayout(area);
        }
        self.rebalance_history();
    }

    pub(crate) fn resize_tab(&mut self, index: usize) -> bool {
        let area = self.area();
        let Some(t) = self
            .workspaces
            .iter_mut()
            .flat_map(|w| &mut w.tabs)
            .nth(index)
        else {
            return false;
        };
        t.relayout(area);
        self.rebalance_history();
        true
    }

    fn rebalance_history(&mut self) {
        let count: usize = self
            .workspaces
            .iter()
            .flat_map(|w| &w.tabs)
            .map(|t| t.panes.len())
            .sum();
        let share = (self.config.scrollback_mib << 20) / count.max(1);
        for pane in self
            .workspaces
            .iter_mut()
            .flat_map(|w| &mut w.tabs)
            .flat_map(|t| &mut t.panes)
        {
            pane.term.limit_history(self.config.scrollback, share);
        }
    }

    pub fn apply_config(&mut self, config: Config) {
        self.sidebar = self.show_fleet || config.sidebar;
        self.cancel_clipboard();
        self.config = config;
        self.relayout();
    }

    pub fn tab(&self) -> Option<&Tab> {
        let w = self.workspaces.get(self.ws)?;
        w.tabs.get(w.active)
    }

    pub fn tab_mut(&mut self) -> Option<&mut Tab> {
        let w = self.workspaces.get_mut(self.ws)?;
        w.tabs.get_mut(w.active)
    }

    pub fn focused(&self) -> Option<&PaneRt> {
        let t = self.tab()?;
        t.pane(t.focus)
    }

    pub fn focused_mut(&mut self) -> Option<&mut PaneRt> {
        let t = self.tab_mut()?;
        t.pane_mut(t.focus)
    }

    pub fn focus_rect(&self) -> Option<Rect> {
        let t = self.tab()?;
        t.place(self.area())
            .0
            .into_iter()
            .find(|(id, _)| *id == t.focus)
            .map(|(_, r)| r)
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut PaneRt> {
        self.workspaces
            .iter_mut()
            .flat_map(|w| w.tabs.iter_mut())
            .find_map(|t| t.pane_mut(id))
    }

    fn locate(&self, id: u64) -> Option<(usize, usize)> {
        self.workspaces.iter().enumerate().find_map(|(wi, w)| {
            w.tabs
                .iter()
                .position(|t| t.pane(id).is_some())
                .map(|ti| (wi, ti))
        })
    }

    pub fn visible(&self, id: u64) -> bool {
        self.tab().is_some_and(|t| {
            if t.zoom {
                t.focus == id
            } else {
                t.pane(id).is_some()
            }
        })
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
                let state = match t.status() {
                    Status::Unknown => "",
                    Status::Working => " [working]",
                    Status::Blocked => " [blocked]",
                    Status::Done => " [done]",
                };
                let panes = if t.panes.len() > 1 {
                    format!(" ({} panes)", t.panes.len())
                } else {
                    String::new()
                };
                let state = if t.dead() { " [disconnected]" } else { state };
                out.push_str(&format!(
                    "  {} {}{panes}{state}{}\n",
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
            let pane = spawn(self, Launch::default())?;
            self.workspaces.push(Workspace {
                name: "main".into(),
                tabs: vec![Tab::new(pane)],
                active: 0,
            });
            self.ws = 0;
            self.rebalance_history();
        }
        Ok(())
    }

    /// Records what a pane asked for: title, status (SR-5) and clipboard text (SR-8).
    pub fn note(&mut self, id: u64, notes: Notes) -> Noted {
        let hidden = !self.visible(id);
        let bell_on = self.config.bell;
        let allow = self.config.osc52_write
            && self
                .locate(id)
                .and_then(|(wi, ti)| self.workspaces[wi].tabs[ti].pane(id))
                .is_some_and(|p| {
                    p.host
                        .as_ref()
                        .is_none_or(|h| self.config.host(h).clipboard)
                });
        let label = self
            .locate(id)
            .map(|(wi, ti)| self.workspaces[wi].tabs[ti].label());
        let mut out = Noted::default();
        let Some(pane) = self.pane_mut(id) else {
            return out;
        };
        pane.last_output = Instant::now();
        if hidden && !pane.active && pane.status == Status::Unknown {
            pane.active = true;
            out.redraw = true;
        }
        if let Some(t) = notes.title {
            out.redraw = pane.title != t;
            pane.title = t;
        }
        if let Some(s) = notes.status.filter(|s| *s != pane.status) {
            out.redraw = true;
            out.bell = s == Status::Blocked && hidden && bell_on;
            pane.status = s;
            pane.status_since = Instant::now();
            if let Some(name) = label.as_ref().filter(|_| out.bell) {
                self.message = Some(format!("waiting for you: {name}"));
            }
        }
        if notes.completed
            && hidden
            && bell_on
            && self.config.completion_alerts
            && !out.bell
            && self
                .last_completion
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.last_completion = Some(Instant::now());
            out.bell = true;
            out.redraw = true;
            if self.pending_clip.is_none() {
                self.message = Some(format!("completion reported by pane {id}"));
            }
        }
        if let Some(text) = notes
            .copy
            .filter(|_| allow && self.focused().is_some_and(|p| p.id == id))
            && let Some((key, _)) = self
                .config
                .keys
                .iter()
                .find(|(_, a)| *a == Action::AcceptClipboard)
        {
            self.message = Some(format!(
                "clipboard request: ctrl+{} {} to copy {} characters from {} (30s)",
                self.config.prefix,
                keys::name(*key),
                text.chars().count(),
                label.unwrap_or_default()
            ));
            self.pending_clip = Some((id, Instant::now(), text));
            out.redraw = true;
        }
        out
    }

    pub(crate) fn cancel_clipboard(&mut self) {
        if self.pending_clip.take().is_some()
            && self
                .message
                .as_deref()
                .is_some_and(|m| m.starts_with("clipboard request:"))
        {
            self.message = None;
        }
    }

    /// Clears the "printed recently" marks that have gone quiet. True when something changed.
    pub fn settle_activity(&mut self) -> bool {
        let now = Instant::now();
        let shown: Vec<u64> = self
            .tab()
            .map(|t| t.panes.iter().map(|p| p.id).collect())
            .unwrap_or_default();
        let mut changed = self.pending_clip.as_ref().is_some_and(|(id, when, _)| {
            when.elapsed().as_secs() >= 30 || self.focused().is_none_or(|p| p.id != *id)
        });
        if changed {
            self.cancel_clipboard();
        }
        for p in self
            .workspaces
            .iter_mut()
            .flat_map(|w| w.tabs.iter_mut())
            .flat_map(|t| t.panes.iter_mut())
        {
            if p.active && (shown.contains(&p.id) || now.duration_since(p.last_output) > ACTIVE_FOR)
            {
                p.active = false;
                changed = true;
            }
        }
        changed
    }

    /// An SSH pane whose program ended stays, marked disconnected. False for any other pane.
    pub fn pane_died(&mut self, id: u64) -> bool {
        match self.pane_mut(id).filter(|p| p.host.is_some()) {
            Some(p) => {
                p.dead = true;
                p.status = Status::Unknown;
                true
            }
            None => false,
        }
    }

    fn reconnect(&mut self, spawn: Spawn) {
        let Some((old, host)) = self.focused().map(|p| (p.id, p.host.clone())) else {
            return;
        };
        match spawn(
            self,
            Launch {
                host,
                ..Launch::default()
            },
        ) {
            Ok(new) => {
                if let Some(t) = self.tab_mut() {
                    t.tree.replace(old, new.id);
                    t.focus = new.id;
                    if let Some(slot) = t.panes.iter_mut().find(|p| p.id == old) {
                        *slot = new;
                    }
                }
                self.relayout();
            }
            Err(e) => self.message = Some(format!("cannot reconnect: {e}")),
        }
    }

    fn open_host(&mut self, host: String, spawn: Spawn) {
        if !self.room(0, 1) {
            return;
        }
        let Some(w) = self.workspaces.get(self.ws) else {
            return;
        };
        if w.tabs.len() >= MAX_TABS {
            self.message = Some("workspace tab limit reached".into());
            return;
        }
        let at = w.active + 1;
        match spawn(
            self,
            Launch {
                host: Some(host),
                ..Launch::default()
            },
        ) {
            Ok(pane) => {
                let w = &mut self.workspaces[self.ws];
                w.tabs.insert(at, Tab::new(pane));
                w.active = at;
                self.relayout();
            }
            Err(e) => self.message = Some(format!("cannot start ssh: {e}")),
        }
    }

    /// Forgets a pane whose program ended. True when nothing is left to run.
    pub fn remove_pane(&mut self, id: u64) -> bool {
        if let Some((wi, ti)) = self.locate(id) {
            self.take_pane(wi, ti, id);
        }
        self.workspaces.is_empty()
    }

    fn take_pane(&mut self, wi: usize, ti: usize, id: u64) -> Option<PaneRt> {
        let shown = wi == self.ws && self.workspaces[wi].active == ti;
        let tab = &mut self.workspaces[wi].tabs[ti];
        // A prompt or copy cursor that belonged to the closing pane must not act on its neighbour.
        if shown && tab.focus == id {
            self.ui = Ui::Normal;
            self.copy = Copy::default();
            self.awaiting_key = false;
        }
        let pane = tab.remove(id);
        if tab.panes.is_empty() {
            self.drop_tab(wi, ti);
        } else {
            let area = self.area();
            self.workspaces[wi].tabs[ti].relayout(area);
            self.rebalance_history();
        }
        pane
    }

    fn drop_tab(&mut self, wi: usize, ti: usize) -> Tab {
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
        self.rebalance_history();
        tab
    }

    fn send_keys(&mut self, bytes: Vec<u8>) {
        if let Some(id) = self.tab().map(|t| t.focus) {
            self.send_to(id, bytes);
        }
    }

    /// Passes the user's own input to a pane of the current tab.
    fn send_to(&mut self, id: u64, bytes: Vec<u8>) {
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
                    Key::Up | Key::Ctrl('p') => sel = sel.saturating_sub(1),
                    Key::Down | Key::Ctrl('n') => {
                        sel = (sel + 1).min(fleets.len().saturating_sub(1))
                    }
                    Key::Backspace => {
                        filter.pop();
                        sel = 0;
                    }
                    Key::Char(c) if filter.chars().count() < MAX_NAME => {
                        filter.push(c);
                        sel = 0;
                    }
                    _ => {}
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
                let commands = filter.strip_prefix('>').map(|q| self.commands(q));
                if key == Key::Enter
                    && let Some(entries) = &commands
                {
                    if let Some((action, _)) = entries.get(sel) {
                        self.run(*action, spawn, fx);
                    }
                    return;
                }
                let shown = self.goto_entries(&filter);
                match key {
                    Key::Esc | Key::Ctrl('c') => return,
                    Key::Enter => {
                        if let Some((_, (wi, ti, id))) = shown.get(sel) {
                            self.go(*wi, *ti, *id);
                        }
                        return;
                    }
                    Key::Up | Key::Ctrl('p') => sel = sel.saturating_sub(1),
                    Key::Down | Key::Ctrl('n') => {
                        sel = (sel + 1).min(
                            commands
                                .as_ref()
                                .map_or(shown.len(), Vec::len)
                                .saturating_sub(1),
                        )
                    }
                    Key::Backspace => {
                        filter.pop();
                        sel = 0;
                    }
                    Key::Char(c) if filter.chars().count() < MAX_NAME => {
                        filter.push(c);
                        sel = 0;
                    }
                    _ => {}
                }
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
                    Key::Up | Key::Ctrl('p') => sel = sel.saturating_sub(1),
                    Key::Down | Key::Ctrl('n') => {
                        sel = (sel + 1).min(shown.len().saturating_sub(1))
                    }
                    Key::Backspace => {
                        filter.pop();
                        sel = 0;
                    }
                    Key::Char(c) if filter.len() < MAX_NAME && !c.is_control() => {
                        filter.push(c);
                        sel = 0;
                    }
                    _ => {}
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

    /// The limits of the saved layout also hold while the session runs, so it can always be saved.
    fn room(&mut self, spaces: usize, panes: usize) -> bool {
        let used: usize = self
            .workspaces
            .iter()
            .flat_map(|w| &w.tabs)
            .map(|t| t.panes.len())
            .sum();
        if self.workspaces.len() + spaces > MAX_SPACES {
            self.message = Some(format!("a session holds at most {MAX_SPACES} workspaces"));
        } else if used + panes > MAX_SESSION_PANES {
            self.message = Some(format!("a session holds at most {MAX_SESSION_PANES} panes"));
        } else {
            return true;
        }
        false
    }

    fn new_workspace(&mut self, name: String, spawn: Spawn) {
        if !self.room(1, 1) {
            return;
        }
        match spawn(self, Launch::default()) {
            Ok(pane) => {
                let name = if name.is_empty() {
                    format!("ws {}", self.workspaces.len() + 1)
                } else {
                    name
                };
                self.workspaces.push(Workspace {
                    name,
                    tabs: vec![Tab::new(pane)],
                    active: 0,
                });
                self.ws = self.workspaces.len() - 1;
                self.relayout();
            }
            Err(e) => self.message = Some(format!("cannot start a shell: {e}")),
        }
    }

    fn split(&mut self, side_by_side: bool, spawn: Spawn) {
        let Some(r) = self.focus_rect() else { return };
        let (count, zoomed) = self.tab().map_or((0, false), |t| (t.panes.len(), t.zoom));
        let room = if side_by_side {
            r.w > 2 * MIN_W
        } else {
            r.h > 2 * MIN_H
        };
        if zoomed || !room || count >= MAX_PANES {
            self.message = Some(
                if zoomed {
                    "leave zoom first"
                } else if !room {
                    "the pane is too small to split"
                } else {
                    "a tab holds at most 16 panes"
                }
                .into(),
            );
            return;
        }
        if !self.room(0, 1) {
            return;
        }
        let cwd = self.focused().and_then(PaneRt::cwd);
        match spawn(
            self,
            Launch {
                cwd,
                ..Launch::default()
            },
        ) {
            Ok(pane) => {
                if let Some(t) = self.tab_mut() {
                    t.tree.split(t.focus, side_by_side, pane.id);
                    t.focus = pane.id;
                    t.panes.push(pane);
                }
                self.relayout();
            }
            Err(e) => self.message = Some(format!("cannot start a shell: {e}")),
        }
    }

    pub fn host_matches(&self, host: &str, filter: &str) -> bool {
        let query = if let Some(q) = filter.strip_prefix('!') {
            if !self.config.host(host).production {
                return false;
            }
            q
        } else {
            filter
        };
        if let Some(m) = self.config.inventory.get(host) {
            return m.matches(query);
        }
        query.is_empty()
            || host
                .as_bytes()
                .windows(query.len())
                .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
    }

    pub fn show_hosts(&mut self, mut all: Vec<String>) {
        all.splice(..0, self.config.inventory.keys().cloned());
        if all.is_empty() {
            self.message = Some("no hosts found in ~/.ssh/config".into());
        } else if self.ui == Ui::Normal {
            self.ui = Ui::Hosts {
                all,
                selected: vec![],
                details: false,
                filter: String::new(),
                sel: 0,
            };
        }
    }

    pub fn open_tab(
        &mut self,
        launch: Launch,
        name: Option<String>,
        spawn: Spawn,
    ) -> Result<(), String> {
        if !self.room(0, 1) {
            return Err(self.message.take().unwrap_or_default());
        }
        let Some(w) = self.workspaces.get(self.ws) else {
            return Err("there is no workspace".into());
        };
        if w.tabs.len() >= MAX_TABS {
            return Err(format!("a workspace holds at most {MAX_TABS} tabs"));
        }
        let at = w.active + 1;
        let pane = spawn(self, launch).map_err(|e| e.to_string())?;
        let mut tab = Tab::new(pane);
        tab.name = name;
        let w = &mut self.workspaces[self.ws];
        w.tabs.insert(at, tab);
        w.active = at;
        self.relayout();
        Ok(())
    }

    /// Adds a workspace with the given tabs and shows it. With `dormant`, SSH tabs wait for a reconnect.
    pub fn add_workspace(
        &mut self,
        name: &str,
        tabs: &[TabSpec],
        dormant: bool,
        spawn: Spawn,
    ) -> Result<usize, String> {
        let panes = tabs
            .iter()
            .map(|t| t.saved.as_ref().map_or(1, |s| s.panes.len()))
            .sum();
        if !self.room(1, panes) {
            return Err(self.message.take().unwrap_or_default());
        }
        let mut made: Vec<Tab> = Vec::new();
        for spec in tabs.iter().take(MAX_TABS) {
            match crate::restore::spawn_tab(self, spec, dormant, spawn) {
                Ok(tab) => made.push(tab),
                Err(e) => {
                    made.iter()
                        .flat_map(|t| t.panes.iter())
                        .for_each(PaneRt::hang_up);
                    return Err(format!("cannot start a tab: {e}"));
                }
            }
        }
        if made.is_empty() {
            return Err("no tabs".into());
        }
        let count = made.len();
        let name = Some(clean_label(name))
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("ws {}", self.workspaces.len() + 1));
        self.workspaces.push(Workspace {
            name,
            tabs: made,
            active: 0,
        });
        self.ws = self.workspaces.len() - 1;
        self.relayout();
        Ok(count)
    }

    /// The focused pane's whole scrollback and screen as text (FR-26).
    pub fn scrollback_text(&self) -> Option<String> {
        let p = self.focused()?;
        let (top, bottom) = (-(p.term.history() as i32), p.term.size().1 as i32 - 1);
        Some(
            crate::copy::text(&p.term, (top, 0), (bottom, usize::MAX / 2))
                .trim_end()
                .to_string()
                + "\n",
        )
    }

    /// What is needed to open the same tabs again: names, directories, hosts (FR-3).
    pub fn layout_text(&mut self) -> String {
        for p in self
            .workspaces
            .iter_mut()
            .flat_map(|w| &mut w.tabs)
            .flat_map(|t| &mut t.panes)
            .filter(|p| p.host.is_none())
        {
            p.dir = p.cwd();
        }
        let mut out = String::new();
        for w in &self.workspaces {
            out.push_str(&format!("[[workspace]]\nname = {}\n", quote(&w.name)));
            for t in &w.tabs {
                out.push_str("[[workspace.tab]]\n");
                if let Some(n) = &t.name {
                    out.push_str(&format!("name = {}\n", quote(n)));
                }
                if crate::restore::write_tab(t, &mut out).is_none() {
                    return String::new();
                }
            }
        }
        out
    }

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
    fn remember(&mut self, id: u64) {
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

    fn navigate(&mut self, forward: bool) {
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

    fn go(&mut self, wi: usize, ti: usize, id: u64) {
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

    fn match_col(p: &Pane, line: i32, q: &str) -> Option<usize> {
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

    fn jump_blocked(&mut self) {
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

    fn run(&mut self, action: Action, spawn: Spawn, fx: &mut Vec<Effect>) {
        let wi = self.ws;
        let Some((count, active)) = self.workspaces.get(wi).map(|w| (w.tabs.len(), w.active))
        else {
            return;
        };
        let area = self.area();
        let step = |t: &Tab, by: usize| {
            t.panes
                .iter()
                .position(|p| p.id == t.focus)
                .map(|i| t.panes[(i + by) % t.panes.len()].id)
        };
        match action {
            Action::Detach => fx.push(Effect::Detach),
            Action::ThemePicker => self.ui = Ui::ThemePicker(self.config.preset),
            Action::ReloadConfig => fx.push(Effect::Reload),
            Action::Help => {
                self.ui = Ui::Help {
                    query: None,
                    offset: 0,
                }
            }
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
            Action::FleetPicker => {
                self.ui = Ui::Fleets {
                    filter: String::new(),
                    sel: 0,
                }
            }
            Action::ToggleFleet => {
                self.show_fleet = !self.show_fleet;
                if self.show_fleet {
                    self.sidebar = true;
                }
                self.relayout();
                self.message = Some(match crate::config::remember_fleet(self.show_fleet) {
                    Ok(()) => format!(
                        "Clusters {} · Ctrl+B F to toggle",
                        if self.show_fleet { "shown" } else { "hidden" }
                    ),
                    Err(e) => format!("Could not save preference: {e}"),
                });
            }
            Action::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                self.relayout();
            }
            Action::DuplicateSsh => {
                if let Some(host) = self.focused().and_then(|p| p.host.clone()) {
                    self.open_host(host, spawn);
                } else {
                    self.message = Some("Focus an SSH pane to duplicate it".into());
                }
            }
            Action::NewTab if count >= MAX_TABS => {
                self.message = Some(format!("a workspace holds at most {MAX_TABS} tabs"))
            }
            Action::NewTab if !self.room(0, 1) => {}
            Action::NewTab => {
                let cwd = self.focused().and_then(PaneRt::cwd);
                match spawn(
                    self,
                    Launch {
                        cwd,
                        ..Launch::default()
                    },
                ) {
                    Ok(pane) => {
                        let w = &mut self.workspaces[wi];
                        w.tabs.insert(active + 1, Tab::new(pane));
                        w.active = active + 1;
                        self.relayout();
                    }
                    Err(e) => self.message = Some(format!("cannot start a shell: {e}")),
                }
            }
            Action::CloseTab => {
                for p in self.drop_tab(wi, active).panes {
                    p.hang_up();
                }
            }
            Action::CloseWorkspace => {
                for _ in 0..count {
                    for p in self.drop_tab(wi, 0).panes {
                        p.hang_up();
                    }
                }
            }
            Action::AcceptClipboard => {
                if let Some((_, _, text)) = self.pending_clip.take().filter(|(id, when, _)| {
                    when.elapsed().as_secs() < 30 && self.focused().is_some_and(|p| p.id == *id)
                }) {
                    fx.push(Effect::Copy(text));
                } else {
                    self.message = Some("no clipboard request for this pane".into());
                }
            }
            Action::CopyMode => {
                if let Some(p) = self.focused() {
                    self.copy = Copy::start(&p.term);
                    self.ui = Ui::Copy;
                }
            }
            Action::SplitRight => self.split(true, spawn),
            Action::SplitDown => self.split(false, spawn),
            Action::ClosePane => {
                let id = self.workspaces[wi].tabs[active].focus;
                if let Some(p) = self.take_pane(wi, active, id) {
                    p.hang_up();
                }
            }
            Action::Inspect => {
                if let Some(p) = self.focused()
                    && let Some(pid) = p.foreground()
                {
                    fx.push(Effect::Inspect(p.id, pid));
                } else {
                    self.message = Some("foreground process unavailable".into());
                }
            }
            Action::Zoom | Action::Float => {
                let t = &mut self.workspaces[wi].tabs[active];
                let floating = action == Action::Float;
                t.zoom = (!t.zoom || t.floating != floating) && (floating || t.panes.len() > 1);
                t.floating = floating && t.zoom;
                self.relayout();
            }
            Action::ResizeMode => {
                let t = &self.workspaces[wi].tabs[active];
                if t.panes.len() > 1 && !t.zoom {
                    self.ui = Ui::Resize;
                }
            }
            Action::FocusLeft | Action::FocusRight | Action::FocusUp | Action::FocusDown => {
                let dir = match action {
                    Action::FocusLeft => Dir::Left,
                    Action::FocusRight => Dir::Right,
                    Action::FocusUp => Dir::Up,
                    _ => Dir::Down,
                };
                let t = &mut self.workspaces[wi].tabs[active];
                if let Some(id) = layout::neighbor(&t.place(area).0, t.focus, dir) {
                    t.focus = id;
                }
            }
            Action::NextPane | Action::PrevPane => {
                let t = &mut self.workspaces[wi].tabs[active];
                let by = if action == Action::NextPane {
                    1
                } else {
                    t.panes.len().saturating_sub(1)
                };
                if let Some(id) = step(t, by).filter(|_| !t.zoom) {
                    t.focus = id;
                }
            }
            Action::Back | Action::Forward => self.navigate(action == Action::Forward),
            Action::JumpBlocked => self.jump_blocked(),
            Action::Goto => {
                self.ui = Ui::Goto {
                    filter: String::new(),
                    sel: 0,
                }
            }
            Action::RenamePane => {
                let now = self
                    .focused()
                    .and_then(|p| p.name.clone())
                    .unwrap_or_default();
                self.ui = Ui::Prompt(Prompt::RenamePane, now);
            }
            Action::SwapLeft | Action::SwapRight | Action::SwapUp | Action::SwapDown => {
                let dir = match action {
                    Action::SwapLeft => Dir::Left,
                    Action::SwapRight => Dir::Right,
                    Action::SwapUp => Dir::Up,
                    _ => Dir::Down,
                };
                let t = &mut self.workspaces[wi].tabs[active];
                if let Some(other) =
                    layout::neighbor(&t.place(area).0, t.focus, dir).filter(|_| !t.zoom)
                {
                    t.tree.swap(t.focus, other);
                }
                self.relayout();
            }
            Action::EditScrollback => fx.push(Effect::EditScrollback),
            Action::HostPicker => fx.push(Effect::PickHost),
        }
        if self.workspaces.is_empty() {
            fx.push(Effect::Stop);
        }
    }

    pub fn fleets(&self, filter: &str) -> Vec<(&str, usize)> {
        let mut counts = std::collections::BTreeMap::new();
        for m in self.config.inventory.values() {
            *counts.entry(m.cluster.as_str()).or_default() += 1;
        }
        for name in self.config.local_clusters.keys() {
            counts.entry(name.as_str()).or_default();
        }
        let query = filter.to_ascii_lowercase();
        counts
            .into_iter()
            .filter(|(name, _)| name.to_ascii_lowercase().contains(&query))
            .collect()
    }
    fn cluster_menu(&mut self, id: String, x: u16, y: u16, spawn: Spawn) {
        let local = self.config.local_clusters.contains_key(&id);
        if id.contains('/') || (!local && !self.fleet_current(&id)) {
            self.fleet_tab(&id, "menu", spawn);
        } else {
            self.last_click = None;
            self.ui = Ui::Menu {
                x,
                y,
                items: FLEET_MENU
                    .iter()
                    .filter(|label| {
                        !local
                            || !matches!(
                                label.as_bytes()[0],
                                b'f' | b'h' | b'k' | b'g' | b't' | b'r'
                            )
                    })
                    .map(|label| MenuItem::Fleet(id.clone(), label))
                    .collect(),
                sel: 0,
            };
        }
    }
    fn setup_tab(&mut self, action: &str, spawn: Spawn) {
        if crate::config::OWN_SETTINGS.get().is_some() {
            self.message = Some("Use a standard session for shared cluster setup".into());
            return;
        }
        let program = vec![
            "/proc/self/exe".into(),
            "__setup".into(),
            action.trim().into(),
        ];
        if let Err(e) = self.open_tab(
            Launch {
                program: Some(program),
                ..Launch::default()
            },
            Some("Settings".into()),
            spawn,
        ) {
            self.message = Some(e);
        }
    }
    fn fleet_current(&self, id: &str) -> bool {
        crate::inventory::load().is_ok_and(|now| {
            crate::inventory::stamp(&now, id) == crate::inventory::stamp(&self.config.inventory, id)
        })
    }
    fn fleet_tab(&mut self, id: &str, action: &str, spawn: Spawn) {
        let program = vec![
            "/proc/self/exe".into(),
            "__fleet_review".into(),
            id.to_owned(),
            crate::inventory::target_stamp(&self.config.inventory, &self.config.local_clusters, id),
            action.into(),
        ];
        if let Err(e) = self.open_tab(
            Launch {
                program: Some(program),
                ..Launch::default()
            },
            Some(format!("Fleet {id}")),
            spawn,
        ) {
            self.message = Some(e);
        }
    }
    fn select_menu(&mut self, item: &MenuItem, spawn: Spawn, fx: &mut Vec<Effect>) {
        match item {
            MenuItem::Action(Action::NewWorkspace) => self.new_workspace(String::new(), spawn),
            MenuItem::Action(a) => self.run(*a, spawn, fx),
            MenuItem::Fleet(id, label) => {
                let key = &label[..1];
                match key {
                    "C" => (),
                    "g" | "t" | "r" => {
                        if !self.fleet_current(id) {
                            self.fleet_tab(id, "menu", spawn);
                            return;
                        }
                        let all: Vec<_> = self
                            .config
                            .inventory
                            .iter()
                            .filter(|(_, m)| m.cluster == *id)
                            .map(|(k, _)| k.clone())
                            .collect();
                        if key == "r" {
                            self.ui = Ui::Hosts {
                                all,
                                selected: vec![],
                                details: false,
                                filter: String::new(),
                                sel: 0,
                            };
                            return;
                        }
                        let layout = if key == "g" { "grid" } else { "tabs" };
                        if let Err(e) = crate::inventory::tabs(&all, layout)
                            .and_then(|tabs| self.add_workspace(id, &tabs, false, spawn))
                        {
                            self.message = Some(e);
                        }
                    }
                    _ => self.fleet_tab(id, key, spawn),
                }
            }
        }
    }
    fn open_menu(&mut self, x: u16, y: u16, items: &'static [Action]) {
        self.last_click = None;
        self.ui = Ui::Menu {
            x,
            y,
            items: items.iter().copied().map(MenuItem::Action).collect(),
            sel: 0,
        };
    }

    pub fn menu_border(&self, rows: usize) -> u16 {
        u16::from(usize::from(self.size.1) >= rows + 3)
    }

    /// Where a menu asked for at this point is drawn so that it stays on the screen.
    pub fn menu_corner(&self, x: u16, y: u16, rows: usize) -> (u16, u16) {
        let (w, h) = self.size;
        (
            x.min(w.saturating_sub(MENU_WIDTH)),
            y.min(h.saturating_sub(rows as u16 + 1 + 2 * self.menu_border(rows))),
        )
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

    fn mouse(&mut self, m: Mouse, spawn: Spawn, fx: &mut Vec<Effect>) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    fn pane(id: u64, setup: &[u8]) -> (PaneRt, Receiver<queue::Write>) {
        let (input, rx) = queue::channel(64);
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
                alive: Arc::new(AtomicBool::new(true)),
                status: Status::Unknown,
                status_since: Instant::now(),
                host: None,
                dead: false,
                active: false,
                last_output: Instant::now(),
                name: None,
                dir: None,
                snapshot: false,
            },
            rx,
        )
    }

    fn state(setup: &[u8]) -> (State, Receiver<queue::Write>) {
        let mut s = State::new(Config::default());
        s.size = (100, 30);
        let (p, rx) = pane(1, setup);
        s.workspaces.push(Workspace {
            name: "main".into(),
            tabs: vec![Tab::new(p)],
            active: 0,
        });
        (s, rx)
    }

    #[test]
    fn sr_08_clipboard_requests_require_opt_in_and_expire() {
        let (mut s, _rx) = state(b"");
        let request = || Notes {
            copy: Some("hello".into()),
            ..Notes::default()
        };
        s.note(1, request());
        assert!(s.pending_clip.is_none());
        s.config.osc52_write = true;
        s.note(1, request());
        assert!(s.message.as_deref().unwrap().contains("ctrl+b Y"));
        s.pending_clip.as_mut().unwrap().1 -= Duration::from_secs(31);
        assert!(s.settle_activity());
        assert!(s.pending_clip.is_none() && s.message.is_none());
        s.note(1, request());
        s.apply_config(Config::default());
        assert!(s.pending_clip.is_none());
    }

    #[test]
    fn nfr_06_hidden_tabs_share_history_until_closed() {
        let (mut s, _rx) = state(b"");
        s.size = (120, 24);
        s.sidebar = false;
        for id in 2..=20 {
            s.workspaces[0].tabs.push(Tab::new(pane(id, b"").0));
        }
        s.apply_config(Config {
            scrollback_mib: 1,
            scrollback: 100_000,
            sidebar: false,
            ..Config::default()
        });
        let lines = b"line\r\n".repeat(500);
        for tab in &mut s.workspaces[0].tabs {
            let term = &mut tab.panes[0].term;
            term.feed(&lines);
            assert_eq!(term.history(), (1 << 20) / 20 / (120 * 32 + 64));
        }
        for id in 2..=20 {
            s.remove_pane(id);
        }
        let term = &mut s.focused_mut().unwrap().term;
        term.feed(&lines);
        assert_eq!(term.history(), (1 << 20) / (120 * 32 + 64));
        s.apply_config(Config {
            scrollback: 5,
            ..Config::default()
        });
        assert_eq!(s.focused().unwrap().term.history(), 5);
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
    fn current_tab_reclaims_activity_marker_before_the_cleanup_tick() {
        let (mut s, _rx) = state(b"");
        s.size = (22, 20);
        for id in 2..=5 {
            s.workspaces[0].tabs.push(Tab::new(pane(id, b"").0));
        }
        let ws = &mut s.workspaces[0];
        ws.active = 2;
        ws.tabs[2].name = Some("a-very-long-production-name".into());
        let title = |s: &State| {
            crate::compose::tabbar_items(s)
                .into_iter()
                .find(|i| i.hit == TabHit::Tab(2))
                .unwrap()
                .text
        };
        let before = title(&s);
        assert!(before.contains(" 3 a-very-long-p"));
        s.focused_mut().unwrap().active = true;
        assert_eq!(title(&s), before);
        s.focused_mut().unwrap().status = Status::Blocked;
        assert!(title(&s).contains("! 3"));
    }

    #[test]
    fn sidebar_prioritizes_waiting_panes_and_clicks_the_displayed_entry() {
        let (mut s, _rx) = state(b"");
        s.focused_mut().unwrap().status = Status::Working;
        let mut waiting = pane(2, b"").0;
        waiting.status = Status::Blocked;
        waiting.name = Some("review".into());
        s.workspaces[0].tabs.push(Tab::new(waiting));
        s.config.themes[s.config.preset].ascii_marks = true;
        let screen = crate::compose::compose(&s);
        let row = |y: usize| {
            screen.lines[y]
                .iter()
                .take(23)
                .map(|c| c.ch)
                .collect::<String>()
        };
        assert!(row(7).contains("! review"));
        assert_eq!(
            screen.lines[7][1].fg,
            s.config.themes[s.config.preset].waiting
        );
        assert!(row(8).contains("Needs input"));
        assert!(row(10).contains("* shell"));
        click(&mut s, 0, 4, 8);
        assert_eq!(s.focused().unwrap().id, 2);
        s.size.1 = 9;
        assert_eq!(s.sidebar_agents(s.area()).count(), 1);
        s.size.1 = 8;
        assert_eq!(s.sidebar_agents(s.area()).count(), 0);
        s.size = (100, 24);
        s.config.sidebar_width = 10;
        assert_eq!(s.sidebar_agents(s.area()).count(), 0);
        let screen = crate::compose::compose(&s);
        assert_eq!(screen.lines[0][9].ch, '│');
        assert_eq!(s.area().h, 22);
        s.size.1 = 23;
        assert_eq!(s.area().h, 22);
    }

    #[test]
    fn fr_08_mouse_is_moved_into_pane_coordinates() {
        let (mut s, rx) = state(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            s.area(),
            Rect {
                x: 24,
                y: 1,
                w: 76,
                h: 28
            }
        );
        click(&mut s, 0, 30, 6);
        assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[<0;7;6M");
        let (mut s, rx) = state(b"\x1b[?1000h");
        click(&mut s, 0, 24, 1);
        assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[M !!");
    }

    #[test]
    fn fr_08_mouse_outside_the_pane_or_unasked_for_is_not_sent() {
        let (mut s, rx) = state(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        for (button, x, y) in [
            (0, 100, 5),
            (0, 30, 0),
            (0, 500, 5),
            (0, 30, 29),
            (0, 30, 30),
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
        click(&mut s, 35, 30, 6);
        assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[<35;7;6M");
    }

    #[test]
    fn sr_04_a_prompt_does_not_carry_over_when_its_pane_closes() {
        let (mut s, _rx) = state(b"");
        let (second, _rx2) = pane(2, b"");
        s.workspaces[0].tabs.push(Tab::new(second));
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
    fn tr_13_a_reaped_shell_is_never_signalled_by_its_old_pid() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let (mut p, _rx) = pane(1, b"");
        p.pid = child.id();
        p.alive.store(false, Ordering::SeqCst);
        p.hang_up();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_none());
        p.alive.store(true, Ordering::SeqCst);
        p.hang_up();
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn theme_preview_wraps_and_cancel_restores_the_original() {
        let (mut s, _) = state(b"");
        s.config = Config::parse("[theme]\naccent=11").unwrap();
        let original = s.theme().clone();
        let mut fx = Vec::new();
        s.run(Action::ThemePicker, &mut no_spawn, &mut fx);
        s.key(Key::Up, &mut no_spawn, &mut fx);
        assert_eq!(s.theme(), &s.config.themes[3]);
        assert_ne!(s.theme().bar_bg, original.bar_bg);
        assert_eq!(s.theme().accent, original.accent);
        s.key(Key::Esc, &mut no_spawn, &mut fx);
        assert_eq!(s.theme(), &original);
        assert!(fx.is_empty());
    }

    #[test]
    fn ns_06_palette() {
        let (mut s, _) = state(b"");
        assert!(s.commands("close_tab").is_empty());
        s.ui = Ui::Goto {
            filter: ">help".into(),
            sel: 0,
        };
        s.key(Key::Enter, &mut no_spawn, &mut vec![]);
        assert!(matches!(s.ui, Ui::Help { .. }));
    }
    #[test]
    fn ns_05_search_and_jump() {
        let (mut s, _) = state(b"hello world");
        s.ui = Ui::Goto {
            filter: "/world".into(),
            sel: 0,
        };
        s.key(Key::Enter, &mut no_spawn, &mut vec![]);
        while s.search_step() {}
        s.key(Key::Enter, &mut no_spawn, &mut vec![]);
        assert_eq!(s.ui, Ui::Copy);
        assert_eq!(s.copy.col, 6);
        assert_eq!(
            State::match_col(&s.focused().unwrap().term, -5000, "world"),
            None
        );
    }
    #[test]
    fn ns_15_scoped_and_fair_search() {
        let (mut s, _) = state(&b"hit\r\n".repeat(120));
        let (p, _rx) = pane(2, b"hit");
        s.workspaces.push(Workspace {
            name: "other".into(),
            tabs: vec![Tab::new(p)],
            active: 0,
        });
        for key in [Key::Enter, Key::Ctrl('w')] {
            s.ui = Ui::Goto {
                filter: "/hit".into(),
                sel: 0,
            };
            s.key(key, &mut no_spawn, &mut vec![]);
            while s.search_step() {}
            let Ui::Matches { hits, pending, .. } = &s.ui else {
                panic!()
            };
            assert_eq!(hits.len(), 100);
            assert!(pending.is_empty());
            assert_eq!(hits.iter().any(|h| h.0 == 2), key == Key::Enter);
        }
        s.focused_mut().unwrap().term.feed(b"\x1b[2J\x1b[3J");
        s.key(Key::Enter, &mut no_spawn, &mut vec![]);
        assert_eq!(s.message.as_deref(), Some("match unavailable"));
    }

    #[test]
    fn ns_11_selected_host_and_workspace_stay_visible() {
        let (mut s, _) = state(b"");
        s.size = (32, 6);
        for i in 1..10 {
            s.workspaces.push(Workspace {
                name: format!("project{i}"),
                tabs: vec![],
                active: 0,
            });
        }
        let visible = |s: &State, needle: &str| {
            crate::compose::compose(s).lines.iter().any(|row| {
                row.iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .contains(needle)
            })
        };
        s.ui = Ui::Picker(9);
        assert!(visible(&s, "project9"));
        s.ui = Ui::Hosts {
            selected: vec![],
            details: false,
            all: (0..10).map(|i| format!("host{i}")).collect(),
            filter: String::new(),
            sel: 9,
        };
        assert!(visible(&s, "host9"));
        s.workspaces[0].tabs[0].panes[0].status = Status::Blocked;
        s.ui = Ui::Goto {
            filter: "@".into(),
            sel: 0,
        };
        assert!(visible(&s, "WAIT 0m #1 shell"));
    }
    #[test]
    fn ns_21_completion_is_opt_in_hidden_and_limited() {
        let (mut s, _) = state(b"");
        let (other, _) = pane(2, b"");
        s.workspaces[0].tabs.push(Tab::new(other));
        let event = || Notes {
            completed: true,
            ..Notes::default()
        };
        assert!(!s.note(2, event()).bell);
        s.config.completion_alerts = true;
        assert!(!s.note(1, event()).bell);
        assert!(s.note(2, event()).bell);
        assert!(!s.note(2, event()).bell);
        assert_eq!(s.workspaces[0].tabs[1].status(), Status::Unknown);
    }
    #[test]
    fn ns_23_bounded_history_discards_forward_branch() {
        let (mut s, _) = state(b"");
        for id in 1..=64 {
            s.remember(id);
        }
        assert_eq!(s.history.len(), 32);
        assert_eq!(s.history.front(), Some(&33));
        s.position = 2;
        s.remember(99);
        assert_eq!(s.history, VecDeque::from([33, 34, 35, 99]));
        assert!(!s.host_matches("devbox", "db"));
        assert!(!s.host_matches("db", "!"));
    }
    #[test]
    fn ns_02_agent_filter() {
        let (mut s, _) = state(b"");
        assert!(s.goto_entries("@").is_empty());
        s.workspaces[0].tabs[0].panes[0].status = Status::Blocked;
        assert!(s.goto_entries("@blocked")[0].0.contains("Blocked"));
        assert!(s.goto_entries("@done").is_empty());
        s.workspaces[0].name = "done".into();
        assert!(s.goto_entries("@done").is_empty());
        let (mut second, _rx) = pane(2, b"");
        second.status = Status::Working;
        second.name = Some("blocked".into());
        s.workspaces[0].tabs.insert(0, Tab::new(second));
        assert_eq!(s.goto_entries("@")[0].1.2, 1);
        assert_eq!(s.goto_entries("@blocked").len(), 1);
        assert_eq!(s.goto_entries("@working blk")[0].1.2, 2);
        s.workspaces[0].tabs[0].panes[0].dead = true;
        assert_eq!(s.goto_entries("@").len(), 1);
    }
    #[test]
    fn fr_25_fuzzy_matches_letters_in_order() {
        assert!(
            fuzzy("", "anything")
                && fuzzy("mst", "main / 1 muster")
                && fuzzy("M 1", "main / 1 x")
                && fuzzy("日", "日本")
        );
        assert!(!fuzzy("tsm", "muster") && !fuzzy("mm", "m") && !fuzzy("x", ""));
    }

    fn no_spawn(_: &State, _: Launch) -> io::Result<PaneRt> {
        Err(io::Error::other("no"))
    }

    fn press(button: u16, x: u16, y: u16, release: bool) -> Token {
        Token::Mouse(Mouse {
            button,
            x,
            y,
            release,
        })
    }

    fn long() -> Vec<u8> {
        (1..=90)
            .map(|n| format!("row{n}"))
            .collect::<Vec<_>>()
            .join("\r\n")
            .into_bytes()
    }

    #[test]
    fn tr_11_scroll_keys_move_the_view_and_send_nothing() {
        let (mut s, rx) = state(&long());
        let mut at = |k| {
            s.on_tokens(vec![Token::Scroll(k)], &mut no_spawn);
            s.focused().unwrap().term.offset()
        };
        assert_eq!(at(Scroll::PageUp), 28);
        assert_eq!(at(Scroll::PageUp), 56);
        assert_eq!(at(Scroll::PageDown), 28);
        assert_eq!(at(Scroll::Top), 61);
        assert_eq!(at(Scroll::Bottom), 0);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn tr_11_scroll_keys_go_to_a_full_screen_program() {
        let (mut s, rx) = state(b"\x1b[?1049h");
        s.on_tokens(vec![Token::Scroll(Scroll::PageUp)], &mut no_spawn);
        assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[5;2~");
    }

    #[test]
    fn tr_11_scroll_keys_move_by_pages_in_copy_mode() {
        let (mut s, rx) = state(&long());
        s.on_tokens(
            vec![
                Token::Prefix,
                Token::Raw(b"[".to_vec()),
                Token::Scroll(Scroll::Top),
            ],
            &mut no_spawn,
        );
        assert!(s.ui == Ui::Copy && s.focused().unwrap().term.offset() == 61);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn fr_08_the_badge_shows_the_position_and_a_click_returns() {
        let (mut s, rx) = state(&long());
        s.on_tokens(vec![Token::Scroll(Scroll::Top)], &mut no_spawn);
        let row: String = crate::compose::compose(&s).lines[1]
            .iter()
            .map(|c| c.ch)
            .collect();
        assert!(row.ends_with(" ↑ 61/61 "), "{row}");
        s.on_tokens(
            vec![press(0, 80, 1, false), press(0, 80, 1, true)],
            &mut no_spawn,
        );
        assert_eq!(s.focused().unwrap().term.offset(), 61);
        s.on_tokens(
            vec![press(0, 95, 1, false), press(0, 95, 1, true)],
            &mut no_spawn,
        );
        assert_eq!(s.focused().unwrap().term.offset(), 0);
        assert!(s.drag.is_none() && rx.try_recv().is_err());
    }

    #[test]
    fn fr_08_a_selection_past_the_edge_scrolls_until_release() {
        let (mut s, _rx) = state(&long());
        s.edge_scroll();
        assert_eq!(s.focused().unwrap().term.offset(), 0);
        s.on_tokens(
            vec![press(0, 24, 2, false), press(32, 24, 0, false)],
            &mut no_spawn,
        );
        assert_eq!(s.edge(), Some(1));
        for _ in 0..40 {
            s.edge_scroll();
        }
        assert_eq!(s.edge(), None);
        let fx = s.on_tokens(vec![press(0, 24, 0, true)], &mut no_spawn);
        let [Effect::Copy(text)] = fx.as_slice() else {
            panic!("{fx:?}")
        };
        assert!(text.starts_with("row1\nrow2\n") && text.lines().count() == 63);
        assert!(s.edge().is_none());
        s.on_tokens(
            vec![press(0, 24, 9, false), press(32, 24, 29, false)],
            &mut no_spawn,
        );
        assert_eq!(s.edge(), Some(-1));
        s.end_drag();
        assert!(s.edge().is_none() && !s.selecting);
    }

    #[test]
    fn fr_08_dragging_selects_text_and_copies_on_release() {
        let (mut s, rx) = state(b"hello world\r\nsecond line");
        let none =
            &mut |_: &State, _: Launch| -> io::Result<PaneRt> { Err(io::Error::other("no")) };
        let m = |button, x, y, release| {
            Token::Mouse(Mouse {
                button,
                x,
                y,
                release,
            })
        };
        assert!(s.on_tokens(vec![m(0, 30, 1, false)], none).is_empty());
        assert!(s.on_tokens(vec![m(32, 28, 2, false)], none).is_empty());
        assert!(s.selecting && s.copy.selection() == Some(((0, 6), (1, 4))));
        assert_eq!(
            s.on_tokens(vec![m(0, 28, 2, true)], none),
            vec![Effect::Copy("world\nsecon".into())]
        );
        assert!(!s.selecting && s.drag.is_none() && s.copy.anchor.is_none());
        assert!(
            s.on_tokens(vec![m(0, 30, 1, false), m(0, 30, 1, true)], none)
                .is_empty()
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn tr_18_sr_11_a_link_opens_only_after_ctrl_click_and_a_yes() {
        let (mut s, rx) = state(
            b"go to https://example.com/path now \x1b]8;;javascript:alert(1)\x07bad\x1b]8;;\x07",
        );
        let none =
            &mut |_: &State, _: Launch| -> io::Result<PaneRt> { Err(io::Error::other("no")) };
        let m = |button, x| {
            Token::Mouse(Mouse {
                button,
                x,
                y: 1,
                release: false,
            })
        };
        assert!(
            s.on_tokens(
                vec![
                    m(0, 24 + 10),
                    Token::Mouse(Mouse {
                        button: 0,
                        x: 34,
                        y: 1,
                        release: true
                    })
                ],
                none
            )
            .is_empty()
        );
        assert_eq!(s.ui, Ui::Normal);
        s.on_tokens(vec![m(16, 24 + 36)], none);
        assert_eq!(s.ui, Ui::Normal);
        s.on_tokens(vec![m(16, 24 + 10)], none);
        assert_eq!(s.ui, Ui::OpenLink("https://example.com/path".into()));
        assert!(
            s.on_tokens(vec![Token::Raw(b"n".to_vec())], none)
                .is_empty()
        );
        assert_eq!(s.ui, Ui::Normal);
        s.on_tokens(vec![m(16, 24 + 10)], none);
        assert!(
            s.on_tokens(vec![Token::Raw(b"\r".to_vec())], none)
                .is_empty()
        );
        s.on_tokens(vec![m(16, 24 + 10)], none);
        assert_eq!(
            s.on_tokens(vec![Token::Raw(b"y".to_vec())], none),
            vec![Effect::OpenLink("https://example.com/path".into())]
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn sr_04_keys_reach_only_the_focused_pane() {
        let (mut s, rx1) = state(b"");
        let (second, rx2) = pane(2, b"");
        s.workspaces[0].tabs.push(Tab::new(second));
        s.on_tokens(
            vec![Token::Raw(b"one".to_vec()), Token::Paste(b"p".to_vec())],
            &mut |_, _| Err(io::Error::other("no")),
        );
        s.on_tokens(
            vec![Token::Prefix, Token::Raw(b"2two".to_vec())],
            &mut |_, _| Err(io::Error::other("no")),
        );
        assert_eq!(
            rx1.try_iter().map(|w| w.bytes.clone()).collect::<Vec<_>>(),
            vec![b"one".to_vec(), b"p".to_vec()]
        );
        assert_eq!(
            rx2.try_iter().map(|w| w.bytes.clone()).collect::<Vec<_>>(),
            vec![b"two".to_vec()]
        );
    }
}
