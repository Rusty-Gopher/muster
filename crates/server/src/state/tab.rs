use super::*;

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
pub(super) fn short_title(title: &str) -> String {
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

    pub(super) fn relayout(&mut self, area: Rect) {
        for (id, r) in self.place(area).0 {
            if let Some(p) = self.pane_mut(id) {
                p.resize(r.w, r.h);
            }
        }
    }

    /// Takes a pane out of the tab. The tab is empty when this returns `None` for the tree.
    pub(super) fn remove(&mut self, id: u64) -> Option<PaneRt> {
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
