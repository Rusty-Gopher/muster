//! The user's config file: prefix, keys, theme, sidebar (FR-21, SR-21).

use crate::keys::{self, Key};
use muster_proto::{Color, Rgb};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use toml::{Table, Value};

const MAX_SPEC_TABS: usize = 64;
/// Set once in a server started with fresh settings; panes keep the usual environment.
pub(crate) static OWN_SETTINGS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// The toggle is shared by ordinary sessions. Explicit sidebar=false wins on startup.
pub fn fleet_visible() -> bool {
    let Some(path) = Config::path() else {
        return true;
    };
    let uid = rustix::process::getuid().as_raw();
    Config::load(&path, uid).is_ok_and(|c| c.sidebar)
        && !matches!(read_own_or_missing(&path.with_file_name("fleet.visible"),uid),Ok(Some(v)) if v.trim()=="off")
}
pub fn remember_fleet(visible: bool) -> Result<(), String> {
    if OWN_SETTINGS.get().is_some() {
        return Err("fresh session only".into());
    }
    let path = Config::path()
        .ok_or("no config directory")?
        .with_file_name("fleet.visible");
    replace_private(&path, if visible { "on\n" } else { "off\n" }).map_err(|e| e.to_string())
}

/// Atomic replacement, including when a previous file has broader permissions.
pub fn replace_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::{
        fs,
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    };
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let tmp = dir.join(format!(
        ".muster-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = f
        .write_all(text.as_bytes())
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub const MAX_OWN_FILE: u64 = 1 << 20;
pub(crate) const MAX_SPACES: usize = 32;
/// Panes in one session, and so in its saved layout.
pub(crate) const MAX_SESSION_PANES: usize = 256;

/// One tab in a workspace file or in the saved layout (FR-3, FR-20).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TabSpec {
    pub name: Option<String>,
    pub dir: Option<PathBuf>,
    pub host: Option<String>,
    pub(crate) saved: Option<crate::restore::Saved>,
    pub(crate) read: Option<crate::incident::Read>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Detach,
    NewTab,
    DuplicateSsh,
    CloseTab,
    NextTab,
    PrevTab,
    RenameTab,
    MoveTabLeft,
    MoveTabRight,
    ToggleSidebar,
    FleetPicker,
    ToggleFleet,
    CopyMode,
    AcceptClipboard,
    Help,
    ThemePicker,
    WorkspacePicker,
    NewWorkspace,
    RenameWorkspace,
    CloseWorkspace,
    ReloadConfig,
    SplitRight,
    SplitDown,
    ClosePane,
    Zoom,
    Float,
    Inspect,
    Back,
    Forward,
    ResizeMode,
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    NextPane,
    PrevPane,
    JumpBlocked,
    HostPicker,
    SwapLeft,
    SwapDown,
    SwapUp,
    SwapRight,
    RenamePane,
    Goto,
    EditScrollback,
}

/// Action, config name, default key, help text.
pub const ACTIONS: &[(Action, &str, &str, &str)] = &[
    (
        Action::AcceptClipboard,
        "accept_clipboard",
        "Y",
        "accept clipboard request",
    ),
    (
        Action::Float,
        "float",
        "f",
        "float the focused pane or restore the layout",
    ),
    (
        Action::Inspect,
        "inspect",
        "i",
        "inspect foreground CPU time and memory",
    ),
    (Action::Back, "back", "{", "return to the previous pane"),
    (
        Action::Forward,
        "forward",
        "}",
        "go forward in pane history",
    ),
    (Action::ThemePicker, "theme_picker", "t", "choose theme"),
    (Action::Help, "help", "?", "show this help"),
    (Action::Detach, "detach", "q", "detach; panes keep running"),
    (Action::NewTab, "new_tab", "c", "new tab"),
    (
        Action::DuplicateSsh,
        "duplicate_ssh",
        "u",
        "duplicate SSH tab",
    ),
    (Action::CloseTab, "close_tab", "X", "close tab"),
    (Action::NextTab, "next_tab", "n", "next tab"),
    (Action::PrevTab, "prev_tab", "p", "previous tab"),
    (Action::RenameTab, "rename_tab", "T", "rename tab"),
    (Action::MoveTabLeft, "move_tab_left", "<", "move tab left"),
    (
        Action::MoveTabRight,
        "move_tab_right",
        ">",
        "move tab right",
    ),
    (
        Action::FleetPicker,
        "fleet_picker",
        "a",
        "choose a fleet and open its actions",
    ),
    (
        Action::ToggleFleet,
        "toggle_fleet",
        "F",
        "show or hide clusters (remember choice)",
    ),
    (
        Action::ToggleSidebar,
        "toggle_sidebar",
        "b",
        "show or hide the sidebar",
    ),
    (
        Action::CopyMode,
        "copy_mode",
        "[",
        "copy mode and scrollback",
    ),
    (
        Action::WorkspacePicker,
        "workspace_picker",
        "w",
        "choose a workspace",
    ),
    (Action::NewWorkspace, "new_workspace", "N", "new workspace"),
    (
        Action::RenameWorkspace,
        "rename_workspace",
        "W",
        "rename workspace",
    ),
    (
        Action::CloseWorkspace,
        "close_workspace",
        "D",
        "close workspace",
    ),
    (
        Action::ReloadConfig,
        "reload_config",
        "R",
        "reload the config file",
    ),
    (
        Action::SplitRight,
        "split_right",
        "v",
        "split: new pane to the right",
    ),
    (
        Action::SplitDown,
        "split_down",
        "-",
        "split: new pane below",
    ),
    (
        Action::FocusLeft,
        "focus_left",
        "h",
        "focus the pane to the left",
    ),
    (Action::FocusDown, "focus_down", "j", "focus the pane below"),
    (Action::FocusUp, "focus_up", "k", "focus the pane above"),
    (
        Action::FocusRight,
        "focus_right",
        "l",
        "focus the pane to the right",
    ),
    (Action::NextPane, "next_pane", "tab", "next pane"),
    (Action::PrevPane, "prev_pane", "shift+tab", "previous pane"),
    (Action::ClosePane, "close_pane", "x", "close pane"),
    (
        Action::Zoom,
        "zoom",
        "z",
        "zoom the pane to the whole tab, and back",
    ),
    (
        Action::ResizeMode,
        "resize_mode",
        "r",
        "resize with h j k l, any other key ends",
    ),
    (
        Action::JumpBlocked,
        "jump_blocked",
        "o",
        "go to the next session waiting for you",
    ),
    (
        Action::HostPicker,
        "host_picker",
        "s",
        "open an SSH host in a new tab",
    ),
    (
        Action::SwapLeft,
        "swap_left",
        "H",
        "swap with the pane to the left",
    ),
    (
        Action::SwapDown,
        "swap_down",
        "J",
        "swap with the pane below",
    ),
    (Action::SwapUp, "swap_up", "K", "swap with the pane above"),
    (
        Action::SwapRight,
        "swap_right",
        "L",
        "swap with the pane to the right",
    ),
    (Action::RenamePane, "rename_pane", "P", "rename pane"),
    (
        Action::Goto,
        "goto",
        "g",
        "go to any workspace, tab or pane",
    ),
    (
        Action::EditScrollback,
        "edit_scrollback",
        "e",
        "open the scrollback in your editor",
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub ascii_marks: bool,
    pub accent: Color,
    pub accent_fg: Color,
    pub bar_fg: Color,
    pub bar_bg: Color,
    pub dim: Color,
    pub sidebar_bg: Color,
    pub waiting: Color,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The letter of the prefix key: `b` for ctrl+b.
    pub prefix: char,
    pub mouse: bool,
    pub scrollback: usize,
    pub scrollback_mib: usize,
    pub osc52_write: bool,
    pub sidebar: bool,
    pub sidebar_width: u16,
    pub keys: Vec<(Key, Action)>,
    pub preset: usize,
    pub themes: [Theme; PRESETS.len()],
    /// Program and arguments that take the text to copy on stdin.
    pub clipboard: Option<Vec<String>>,
    /// Program and arguments that open a web link given as the last argument.
    pub opener: Option<Vec<String>>,
    /// The `ssh` program; the system one when unset.
    pub ssh: Option<String>,
    pub bell: bool,
    pub completion_alerts: bool,
    pub ssh_alerts: bool,
    pub local_clusters: crate::inventory::LocalClusters,
    pub inventory: crate::inventory::Inventory,
    pub hosts: Vec<(String, HostStyle)>,
}

/// How one SSH host is shown and what it may do (FR-19, SR-8).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HostStyle {
    pub color: Option<Color>,
    pub production: bool,
    pub clipboard: bool,
}

pub const PRESETS: [&str; 4] = ["dark", "light", "contrast", "terminal"];

fn palettes() -> [Theme; PRESETS.len()] {
    use Color::{Default as Native, Indexed as I};
    let palette =
        |[accent, accent_fg, bar_fg, bar_bg, dim, sidebar_bg, waiting]: [Color; 7]| Theme {
            ascii_marks: false,
            accent,
            accent_fg,
            bar_fg,
            bar_bg,
            dim,
            sidebar_bg,
            waiting,
        };
    [
        Theme {
            ascii_marks: false,
            accent: Color::Rgb(Rgb(98, 222, 197)),
            accent_fg: Color::Rgb(Rgb(16, 21, 29)),
            bar_fg: Color::Rgb(Rgb(217, 225, 235)),
            bar_bg: Color::Rgb(Rgb(28, 37, 50)),
            dim: Color::Rgb(Rgb(154, 170, 189)),
            sidebar_bg: Color::Rgb(Rgb(21, 29, 40)),
            waiting: Color::Rgb(Rgb(255, 208, 128)),
        },
        palette([I(4), I(15), I(0), I(15), I(8), I(15), I(1)]),
        palette([I(11), I(0), I(15), I(0), I(15), I(0), I(11)]),
        palette([I(6), I(0), Native, Native, Native, Native, Native]),
    ]
}

impl Default for Config {
    fn default() -> Self {
        Config {
            prefix: 'b',
            mouse: true,
            scrollback: 4_000,
            scrollback_mib: 192,
            osc52_write: false,
            sidebar: true,
            sidebar_width: 24,
            keys: ACTIONS
                .iter()
                .filter_map(|(a, _, k, _)| Some((keys::parse(k)?, *a)))
                .collect(),
            preset: 0,
            themes: palettes(),
            clipboard: None,
            opener: None,
            ssh: None,
            bell: true,
            completion_alerts: false,
            ssh_alerts: false,
            local_clusters: Default::default(),
            inventory: Default::default(),
            hosts: Vec::new(),
        }
    }
}

fn home_path(s: &str) -> Result<PathBuf, String> {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set".to_string())
    };
    let path = match s {
        "~" => home()?,
        _ => match s.strip_prefix("~/") {
            Some(rest) => home()?.join(rest),
            None => PathBuf::from(s),
        },
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("dir: {s}: must start with / or ~"))
    }
}

pub(crate) fn tab_specs(v: Option<&Value>) -> Result<Vec<TabSpec>, String> {
    let Some(Value::Array(items)) = v else {
        return Err("needs at least one [[tab]]".into());
    };
    if items.is_empty() || items.len() > MAX_SPEC_TABS {
        return Err(format!("needs 1 to {MAX_SPEC_TABS} tabs"));
    }
    let mut out = Vec::new();
    for item in items {
        let Value::Table(t) = item else {
            return Err("tab must be a table".into());
        };
        let mut spec = TabSpec::default();
        for (k, v) in t {
            match (k.as_str(), v) {
                ("name", Value::String(s)) => {
                    spec.name = Some(muster_term::clean_label(s)).filter(|n| !n.is_empty())
                }
                ("dir", Value::String(s)) => spec.dir = Some(home_path(s)?),
                ("host", Value::String(s))
                    if crate::ssh::valid_host(s) || crate::inventory::qualified(s) =>
                {
                    spec.host = Some(s.clone())
                }
                _ => return Err(format!("tab: {k}: unknown key or wrong value")),
            }
        }
        out.push(spec);
    }
    Ok(out)
}

fn toml_error(text: &str, e: toml::de::Error) -> String {
    let line = e.span().map_or(0, |s| {
        text[..s.start.min(text.len())].matches('\n').count() + 1
    });
    format!("line {line}: {}", e.message())
}

/// A workspace file: an optional `name` and a list of `[[tab]]`.
pub fn parse_workspace(text: &str) -> Result<(Option<String>, Vec<TabSpec>), String> {
    let table: Table = text.parse().map_err(|e| toml_error(text, e))?;
    if let Some(Value::Array(entries)) = table.get("fleet") {
        if table.len() != 3 {
            return Err("expected name, fleet and layout".into());
        }
        let name = table
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| muster_proto::valid_name(s))
            .ok_or("invalid fleet name")?;
        let layout = table
            .get("layout")
            .and_then(Value::as_str)
            .ok_or("missing layout")?;
        let ids = entries
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| crate::inventory::qualified(s))
                    .map(String::from)
                    .ok_or("invalid fleet host")
            })
            .collect::<Result<Vec<_>, _>>()?;
        return Ok((Some(name.into()), crate::inventory::tabs(&ids, layout)?));
    }
    let mut name = None;
    for (k, v) in &table {
        match (k.as_str(), v) {
            ("name", Value::String(s)) => {
                name = Some(muster_term::clean_label(s)).filter(|n| !n.is_empty())
            }
            ("tab", _) => {}
            _ => return Err(format!("{k}: unknown key or wrong value")),
        }
    }
    let items = table
        .get("tab")
        .and_then(Value::as_array)
        .ok_or("needs [[tab]]")?;
    let mut tabs = Vec::new();
    let mut total = 0;
    for item in items {
        let tab = crate::restore::parse(item)?;
        total += tab.saved.as_ref().map_or(1, |s| s.panes.len());
        if total > MAX_SPEC_TABS {
            return Err("workspace needs at most 64 panes".into());
        }
        tabs.push(tab);
    }
    if tabs.is_empty() {
        return Err("needs [[tab]]".into());
    }
    Ok((name, tabs))
}

/// The saved layout: a list of `[[workspace]]`, each with a name and tabs.
pub fn parse_layout(text: &str) -> Result<Vec<(String, Vec<TabSpec>)>, String> {
    let table: Table = text.parse().map_err(|e| toml_error(text, e))?;
    let Some(Value::Array(spaces)) = table.get("workspace") else {
        return Err("no workspace".into());
    };
    let mut out = Vec::new();
    if spaces.is_empty() || spaces.len() > MAX_SPACES {
        return Err("invalid workspace count".into());
    }
    let mut total = 0;
    for space in spaces {
        let Value::Table(t) = space else {
            return Err("workspace must be a table".into());
        };
        let name = t
            .get("name")
            .and_then(Value::as_str)
            .map(muster_term::clean_label)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "main".into());
        let Some(Value::Array(items)) = t.get("tab") else {
            return Err("missing tabs".into());
        };
        if items.is_empty() || items.len() > MAX_SPEC_TABS {
            return Err("invalid tab count".into());
        }
        let mut tabs = Vec::new();
        for item in items {
            let tab = crate::restore::parse(item)?;
            total += tab.saved.as_ref().map_or(1, |s| s.panes.len());
            if total > MAX_SESSION_PANES {
                return Err("too many restored panes".into());
            }
            tabs.push(tab);
        }
        out.push((name, tabs));
    }
    Ok(out)
}

/// Writes a string the way TOML reads it back.
pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Reads a file muster will act on. It must be the user's own and not writable by others (SR-21).
pub fn read_own(path: &Path, uid: u32) -> Result<String, String> {
    read_own_or_missing(path, uid)?
        .ok_or_else(|| format!("{}: No such file or directory", path.display()))
}

/// Like `read_own`, with `None` for a file that does not exist. The checks are made on the
/// opened file, so the file cannot be swapped between the check and the read.
pub fn read_own_or_missing(path: &Path, uid: u32) -> Result<Option<String>, String> {
    use rustix::fs::{Mode, OFlags};
    let fd = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(format!("{}: {}", path.display(), std::io::Error::from(e))),
    };
    let file = std::fs::File::from(fd);
    let md = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if md.uid() != uid || md.mode() & 0o022 != 0 || !md.is_file() {
        return Err(format!(
            "{}: must be your own file, not writable by group or others",
            path.display()
        ));
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(file, MAX_OWN_FILE + 1), &mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() as u64 > MAX_OWN_FILE {
        return Err(format!("{}: too large", path.display()));
    }
    Ok(Some(text))
}

fn line_of(text: &str, needle: &str) -> usize {
    text.lines()
        .position(|l| l.trim_start().starts_with(needle))
        .map_or(0, |i| i + 1)
}

fn color(v: &Value) -> Option<Color> {
    match v {
        Value::Integer(i) => u8::try_from(*i).ok().map(Color::Indexed),
        Value::String(s) if s == "default" => Some(Color::Default),
        Value::String(s) => {
            let hex = s
                .strip_prefix('#')
                .filter(|h| h.len() == 6 && h.is_ascii())?;
            let p = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            Some(Color::Rgb(Rgb(p(0)?, p(2)?, p(4)?)))
        }
        _ => None,
    }
}

impl Config {
    pub fn prefix_byte(&self) -> u8 {
        self.prefix as u8 - 0x60
    }

    pub fn host(&self, name: &str) -> HostStyle {
        if let Some(m) = self.inventory.get(name) {
            return m.style.clone();
        }
        self.hosts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, s)| s.clone())
            .unwrap_or_default()
    }

    pub fn action(&self, key: Key) -> Option<Action> {
        self.keys.iter().find(|(k, _)| *k == key).map(|(_, a)| *a)
    }

    pub fn path() -> Option<PathBuf> {
        if let Some(dir) = OWN_SETTINGS.get() {
            return Some(dir.join("config.toml"));
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
        Some(base.join("muster").join("config.toml"))
    }

    /// Loads the file; a missing file gives the defaults. The file must be the user's own (SR-21).
    pub fn load(path: &Path, uid: u32) -> Result<Config, String> {
        match read_own_or_missing(path, uid)? {
            Some(text) => Config::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            None => Ok(Config::default()),
        }
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let table: Table = text.parse().map_err(|e: toml::de::Error| {
            let line = e.span().map_or(0, |s| {
                text[..s.start.min(text.len())].matches('\n').count() + 1
            });
            format!("line {line}: {}", e.message())
        })?;
        let mut c = Config::default();
        let bad = |key: &str, why: &str| {
            format!(
                "line {}: {key}: {why}",
                line_of(text, key.rsplit('.').next().unwrap_or(key))
            )
        };
        for (k, v) in &table {
            match (k.as_str(), v) {
                ("prefix", Value::String(s)) => match keys::parse(s) {
                    Some(Key::Ctrl(ch)) => c.prefix = ch,
                    _ => return Err(bad(k, "must be ctrl plus a letter, like \"ctrl+b\"")),
                },
                ("mouse", Value::Boolean(b)) => c.mouse = *b,
                ("ssh_alerts", Value::Boolean(b)) => c.ssh_alerts = *b,
                ("completion_alerts", Value::Boolean(b)) => c.completion_alerts = *b,
                ("bell", Value::Boolean(b)) => c.bell = *b,
                ("ssh", Value::String(p)) if p.starts_with('/') => c.ssh = Some(p.clone()),
                ("hosts", Value::Table(t)) => {
                    for (name, v) in t {
                        let Value::Table(h) = v else {
                            return Err(bad(&format!("hosts.{name}"), "must be a table"));
                        };
                        if !crate::ssh::valid_host(name) {
                            return Err(bad(&format!("hosts.{name}"), "not a host name"));
                        }
                        let mut style = HostStyle::default();
                        for (k, v) in h {
                            match (k.as_str(), v) {
                                ("production", Value::Boolean(b)) => style.production = *b,
                                ("clipboard", Value::Boolean(b)) => style.clipboard = *b,
                                ("color", v) if color(v).is_some() => style.color = color(v),
                                _ => {
                                    return Err(bad(
                                        &format!("hosts.{name}.{k}"),
                                        "unknown key or wrong value",
                                    ));
                                }
                            }
                        }
                        c.hosts.push((name.clone(), style));
                    }
                }
                ("osc52_write", Value::Boolean(b)) => c.osc52_write = *b,
                ("scrollback_mib", Value::Integer(n)) if (1..=1024).contains(n) => {
                    c.scrollback_mib = *n as usize
                }
                ("scrollback", Value::Integer(n)) if (0..=100_000).contains(n) => {
                    c.scrollback = *n as usize
                }
                ("clipboard", Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_str) => {
                    c.clipboard = Some(
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect(),
                    )
                }
                ("opener", Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_str) => {
                    c.opener = Some(
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect(),
                    )
                }
                ("sidebar", Value::Table(t)) => {
                    for (k, v) in t {
                        match (k.as_str(), v) {
                            ("visible", Value::Boolean(b)) => c.sidebar = *b,
                            ("width", Value::Integer(n)) if (10..=60).contains(n) => {
                                c.sidebar_width = *n as u16
                            }
                            _ => {
                                return Err(bad(
                                    &format!("sidebar.{k}"),
                                    "unknown key or wrong value",
                                ));
                            }
                        }
                    }
                }
                ("theme", Value::Table(t)) => {
                    if let Some(preset) = t.get("preset") {
                        c.preset = PRESETS
                            .iter()
                            .position(|name| Some(*name) == preset.as_str())
                            .ok_or_else(|| {
                                bad("theme.preset", "expected dark, light, contrast or terminal")
                            })?;
                    }
                    // Explicit overrides also apply during live preview.
                    for theme in &mut c.themes {
                        for (k, v) in t {
                            if k == "preset" {
                                continue;
                            }
                            if k == "ascii_marks" {
                                theme.ascii_marks = v.as_bool().ok_or_else(|| {
                                    bad("theme.ascii_marks", "expected true or false")
                                })?;
                                continue;
                            }
                            let col = color(v).ok_or_else(|| {
                                bad(
                                    &format!("theme.{k}"),
                                    "must be \"#rrggbb\", \"default\" or 0 to 255",
                                )
                            })?;
                            match k.as_str() {
                                "accent" => theme.accent = col,
                                "accent_fg" => theme.accent_fg = col,
                                "bar_fg" => theme.bar_fg = col,
                                "bar_bg" => theme.bar_bg = col,
                                "dim" => theme.dim = col,
                                "sidebar_bg" => theme.sidebar_bg = col,
                                "waiting" => theme.waiting = col,
                                _ => return Err(bad(&format!("theme.{k}"), "unknown key")),
                            }
                        }
                    }
                }
                ("keys", Value::Table(t)) => {
                    for (k, v) in t {
                        let action = ACTIONS
                            .iter()
                            .find(|(_, n, _, _)| n == k)
                            .map(|a| a.0)
                            .ok_or_else(|| bad(&format!("keys.{k}"), "unknown action"))?;
                        let key = v
                            .as_str()
                            .and_then(keys::parse)
                            .ok_or_else(|| bad(&format!("keys.{k}"), "not a key name"))?;
                        c.keys.retain(|(old, a)| *a != action && *old != key);
                        c.keys.push((key, action));
                    }
                }
                _ => return Err(bad(k, "unknown key or wrong value")),
            }
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn fr_30_default_keymap_matches_the_table() {
        let c = Config::default();
        let expect = [
            ('?', Action::Help),
            ('t', Action::ThemePicker),
            ('q', Action::Detach),
            ('c', Action::NewTab),
            ('u', Action::DuplicateSsh),
            ('X', Action::CloseTab),
            ('n', Action::NextTab),
            ('p', Action::PrevTab),
            ('T', Action::RenameTab),
            ('b', Action::ToggleSidebar),
            ('a', Action::FleetPicker),
            ('F', Action::ToggleFleet),
            ('[', Action::CopyMode),
            ('w', Action::WorkspacePicker),
            ('N', Action::NewWorkspace),
            ('W', Action::RenameWorkspace),
            ('D', Action::CloseWorkspace),
            ('R', Action::ReloadConfig),
            ('v', Action::SplitRight),
            ('-', Action::SplitDown),
            ('h', Action::FocusLeft),
            ('j', Action::FocusDown),
            ('k', Action::FocusUp),
            ('l', Action::FocusRight),
            ('x', Action::ClosePane),
            ('z', Action::Zoom),
            ('f', Action::Float),
            ('i', Action::Inspect),
            ('{', Action::Back),
            ('}', Action::Forward),
            ('r', Action::ResizeMode),
            ('o', Action::JumpBlocked),
            ('s', Action::HostPicker),
            ('H', Action::SwapLeft),
            ('J', Action::SwapDown),
            ('K', Action::SwapUp),
            ('L', Action::SwapRight),
            ('P', Action::RenamePane),
            ('g', Action::Goto),
            ('e', Action::EditScrollback),
        ];
        for (k, a) in expect {
            assert_eq!(c.action(Key::Char(k)), Some(a), "{k}");
        }
        assert_eq!((c.prefix, c.prefix_byte()), ('b', 2));
        assert_eq!(c.keys.len(), ACTIONS.len());
    }

    #[test]
    fn ns_14_theme_override_and_rejection() {
        for name in ["light", "dark", "contrast", "terminal"] {
            let c = Config::parse(&format!(
                "[theme]\naccent=3\nsidebar_bg=2\nwaiting=5\npreset='{name}'\nascii_marks=true"
            ))
            .unwrap();
            assert_eq!(c.themes[c.preset].accent, Color::Indexed(3));
            assert!(c.themes[c.preset].ascii_marks);
            assert_eq!(c.themes[c.preset].waiting, Color::Indexed(5));
            assert_eq!(c.themes[c.preset].sidebar_bg, Color::Indexed(2));
        }
        assert!(Config::parse("[theme]\npreset='unknown'").is_err());
        assert!(Config::parse("[theme]\nascii_marks=1").is_err());
    }

    #[test]
    fn fr_21_config_is_read() {
        let c = Config::parse("prefix = \"ctrl+a\"\nmouse = false\nscrollback = 500\nclipboard = [\"/usr/bin/wl-copy\"]\n[sidebar]\nvisible = false\nwidth = 30\n[theme]\naccent = \"#ff8000\"\ndim = 8\nbar_bg = \"default\"\n[keys]\nnew_tab = \"t\"\ndetach = \"c\"\n").unwrap();
        assert_eq!(
            (c.prefix, c.mouse, c.scrollback, c.sidebar, c.sidebar_width),
            ('a', false, 500, false, 30)
        );
        assert_eq!(
            (
                c.themes[c.preset].accent,
                c.themes[c.preset].dim,
                c.themes[c.preset].bar_bg
            ),
            (
                Color::Rgb(Rgb(255, 128, 0)),
                Color::Indexed(8),
                Color::Default
            )
        );
        assert_eq!(c.action(Key::Char('t')), Some(Action::NewTab));
        assert_eq!(c.action(Key::Char('c')), Some(Action::Detach));
        assert_eq!(c.action(Key::Char('q')), None);
        assert_eq!(c.clipboard, Some(vec!["/usr/bin/wl-copy".to_string()]));
    }

    #[test]
    fn fr_19_host_styles_are_read() {
        let c = Config::parse("ssh = \"/opt/ssh\"\nbell = false\n[hosts.web1]\ncolor = \"#00ff00\"\n[hosts.\"db.prod\"]\nproduction = true\nclipboard = true\n").unwrap();
        assert_eq!((c.ssh.as_deref(), c.bell), (Some("/opt/ssh"), false));
        assert_eq!(
            c.host("web1"),
            HostStyle {
                color: Some(Color::Rgb(Rgb(0, 255, 0))),
                production: false,
                clipboard: false
            }
        );
        assert_eq!(
            c.host("db.prod"),
            HostStyle {
                color: None,
                production: true,
                clipboard: true
            }
        );
        assert_eq!(c.host("other"), HostStyle::default());
        for bad in [
            "ssh = \"ssh\"\n",
            "[hosts.\"-oProxyCommand\"]\nproduction = true\n",
            "[hosts.web1]\nforward_agent = true\n",
            "[hosts]\nweb1 = 3\n",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sr_21_files_muster_acts_on_are_checked_as_opened() {
        let dir = std::env::temp_dir().join(format!("muster-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let uid = rustix::process::getuid().as_raw();
        assert_eq!(read_own_or_missing(&dir.join("none"), uid), Ok(None));
        assert!(read_own(&dir.join("none"), uid).is_err());
        assert!(read_own(&dir, uid).is_err());
        rustix::fs::mknodat(
            rustix::fs::CWD,
            dir.join("pipe"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert!(read_own(&dir.join("pipe"), uid).is_err());
        std::os::unix::fs::symlink("/dev/zero", dir.join("zero")).unwrap();
        assert!(read_own(&dir.join("zero"), uid).is_err());
        std::fs::write(dir.join("big"), vec![b'a'; (MAX_OWN_FILE + 1) as usize]).unwrap();
        std::fs::set_permissions(dir.join("big"), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            read_own(&dir.join("big"), uid)
                .unwrap_err()
                .contains("too large")
        );
        std::fs::write(dir.join("ok"), "x = 1\n").unwrap();
        std::fs::set_permissions(dir.join("ok"), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_own(&dir.join("ok"), uid).unwrap(), "x = 1\n");
        assert!(read_own(&dir.join("ok"), uid + 1).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr_20_workspace_files_are_read_and_bad_ones_refused() {
        let (name, tabs) = parse_workspace("name = \"api\"\n[[tab]]\nname = \"edit\"\ndir = \"/srv/api\"\n[[tab]]\nhost = \"web1\"\n").unwrap();
        assert_eq!(name.as_deref(), Some("api"));
        assert_eq!(
            tabs,
            vec![
                TabSpec {
                    name: Some("edit".into()),
                    dir: Some("/srv/api".into()),
                    host: None,
                    saved: None,
                    read: None,
                },
                TabSpec {
                    name: None,
                    dir: None,
                    host: Some("web1".into()),
                    saved: None,
                    read: None,
                }
            ]
        );
        for bad in [
            "",
            "name = \"x\"\n",
            "[[tab]]\nhost = \"-oProxyCommand=x\"\n",
            "[[tab]]\ncommand = \"rm -rf ~\"\n",
            "[[tab]]\ndir = \"relative\"\n",
            "run = \"x\"\n[[tab]]\n",
            "tab = 3\n",
            "[[tab]]\nname = \n",
        ] {
            assert!(parse_workspace(bad).is_err(), "{bad:?}");
        }
        assert!(parse_workspace(&"[[tab]]\n".repeat(65)).is_err());
    }

    #[test]
    fn fr_03_layout_text_round_trips_awkward_names() {
        let name = "we\"ird \\ name\twith\nbreak";
        let text = format!(
            "[[workspace]]\nname = {}\n[[workspace.tab]]\ndir = {}\n",
            quote("main"),
            quote(name)
        );
        assert!(parse_layout(&text).is_err());
        let text = format!(
            "[[workspace]]\nname = {}\n[[workspace.tab]]\nname = {}\ndir = {}\n",
            quote(name),
            quote("t"),
            quote("/tmp/a \"b\"\n")
        );
        let spaces = parse_layout(&text).unwrap();
        assert_eq!(spaces[0].0, "we\"ird \\ namewithbreak");
        assert_eq!(
            spaces[0].1[0].dir.as_deref(),
            Some(Path::new("/tmp/a \"b\"\n"))
        );
        assert!(
            parse_layout("x = 1\n").is_err()
                && parse_layout("[[workspace]]\nname = \"a\"\n").is_err()
        );
    }

    #[test]
    fn fr_21_invalid_config_names_the_line() {
        let cases = [
            ("mouse = true\nprefix = \"x\"\n", "line 2"),
            ("a = 1\nb = = 2\n", "line 2"),
            ("\n\nnonsense = 1\n", "line 3"),
            ("[theme]\naccent = \"red\"\n", "line 2"),
            ("[keys]\nfly = \"f\"\n", "line 2"),
            ("[keys]\nnew_tab = \"ctrl+\"\n", "line 2"),
            ("scrollback = -1\n", "line 1"),
            ("[sidebar]\nwidth = 500\n", "line 2"),
            ("clipboard = []\n", "line 1"),
            ("command = \"rm -rf ~\"\n", "line 1"),
        ];
        for (text, line) in cases {
            let e = Config::parse(text).unwrap_err();
            assert!(e.starts_with(line), "{text:?} -> {e}");
        }
    }

    #[test]
    fn sr_21_config_writable_by_others_is_refused() {
        let dir = std::env::temp_dir().join(format!("muster-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let uid = rustix::process::getuid().as_raw();
        assert_eq!(Config::load(&path, uid), Ok(Config::default()));
        std::fs::write(&path, "mouse = false\n").unwrap();
        for mode in [0o664, 0o646, 0o666, 0o620] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(Config::load(&path, uid).is_err(), "{mode:o}");
        }
        assert!(Config::load(&path, uid + 1).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!Config::load(&path, uid).unwrap().mouse);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ns_27_layout_limits_are_exact() {
        let tab = |panes: usize| {
            if panes == 1 {
                return "[[workspace.tab]]\n".to_string();
            }
            let tree = (0..panes - 1)
                .map(|i| format!("v500 {i} "))
                .collect::<String>();
            format!(
                "[[workspace.tab]]\ntree = \"{tree}{}\"\nfocus = 0\npane = [{}]\n",
                panes - 1,
                "{},".repeat(panes)
            )
        };
        let space = |tabs: &str| format!("[[workspace]]\nname = \"w\"\n{tabs}");
        for (text, ok) in [
            (space(&tab(1)).repeat(32), true),
            (space(&tab(1)).repeat(33), false),
            (space(&tab(1).repeat(64)), true),
            (space(&tab(1).repeat(65)), false),
            (space(&tab(16)), true),
            (space(&tab(17)), false),
            (space(&tab(16).repeat(16)), true),
            (space(&tab(16).repeat(16)) + &space(&tab(1)), false),
        ] {
            assert_eq!(parse_layout(&text).is_ok(), ok, "{}", text.len());
        }
    }
}
