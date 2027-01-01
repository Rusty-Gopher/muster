//! Workspaces, tabs, panes and what each key does. No sockets or threads here.

mod actions;
mod keyboard;
mod menus;
mod navigation;
mod pointer;
mod tab;
#[cfg(test)]
mod tests;

pub use tab::{Launch, PaneRt, Tab};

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

    fn spawn_shell(&mut self, spawn: Spawn, cwd: Option<PathBuf>) -> Option<PaneRt> {
        match spawn(
            self,
            Launch {
                cwd,
                ..Launch::default()
            },
        ) {
            Ok(pane) => Some(pane),
            Err(e) => {
                self.message = Some(format!("cannot start a shell: {e}"));
                None
            }
        }
    }

    fn new_workspace(&mut self, name: String, spawn: Spawn) {
        if !self.room(1, 1) {
            return;
        }
        if let Some(pane) = self.spawn_shell(spawn, None) {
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
        if let Some(pane) = self.spawn_shell(spawn, cwd) {
            if let Some(t) = self.tab_mut() {
                t.tree.split(t.focus, side_by_side, pane.id);
                t.focus = pane.id;
                t.panes.push(pane);
            }
            self.relayout();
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
}
