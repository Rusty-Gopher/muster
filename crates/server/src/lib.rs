//! The muster server: owns every pane, enforces who may connect.

#![forbid(unsafe_code)]

pub mod clipboard;
pub mod compose;
pub mod config;
pub mod copy;
pub mod incident;
pub mod input;
pub mod inventory;
pub mod keys;
pub mod layout;
mod queue;
mod restore;
pub mod ssh;
pub mod state;

use compose::compose;
use config::Config;
use input::Input;
use muster_proto::{
    Cell, ClientMsg, Frame, Hello, ServerMsg, VERSION, read_body, session_socket, valid_name,
};
use muster_term::{Palette, Pane, Status};
use rustix::fs::{Mode, OFlags};
use rustix::process::DumpableBehavior;
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use state::{Effect, Launch, PaneRt, State};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX_CONNECTIONS: usize = 8;
const FRAME_GAP: Duration = Duration::from_millis(8);
const KEY_PAUSE: Duration = Duration::from_millis(25);
/// Between steps while a selection is held past the edge of a pane.
const EDGE_STEP: Duration = Duration::from_millis(50);
const CLIENT_ENV: &[&str] = &["SSH_AUTH_SOCK", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"];
const SCRUB_ENV: &[&str] = &[
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "WINDOWID",
    "COLORFGBG",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "LINES",
    "COLUMNS",
    "TERMINFO",
];
const SCRUB_PREFIX: &[&str] = &[
    "KITTY_",
    "WEZTERM_",
    "GNOME_TERMINAL_",
    "VTE_",
    "ALACRITTY_",
    "GHOSTTY_",
    "KONSOLE_",
    "ITERM_",
];

struct Conn(Mutex<UnixStream>);

impl Conn {
    fn send(&self, m: &ServerMsg) -> io::Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_all(&m.encode())
    }
    fn close(&self) {
        let _ = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown(std::net::Shutdown::Both);
    }
}

struct Inner {
    state: State,
    client: Option<Arc<Conn>>,
    generation: u64,
    dirty: bool,
    full: bool,
    bell: bool,
    /// The saved layout was brought back, or there was none (FR-3).
    restored: bool,
    /// The file on disk holds more than this session does; leave it alone.
    hold_layout: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    render_waiting: AtomicBool,
    waiting: AtomicUsize,
    connections: AtomicUsize,
    next_pane: AtomicU64,
    uid: u32,
    clipboard: Arc<clipboard::Clipboard>,
    /// Where the layout is saved; removed when the server ends on purpose (FR-3).
    layout: Option<PathBuf>,
    saving: Mutex<()>,
    sock: PathBuf,
    _lock: File,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        guard
    }

    fn stop(&self) -> ! {
        let (client, finished) = {
            let mut g = self.lock();
            (g.client.take(), g.restored && !g.hold_layout)
        };
        if let Some(c) = client {
            let _ = c.send(&ServerMsg::Exited);
            c.close();
        }
        let _ = fs::remove_file(&self.sock);
        // Kept until exit, so an autosave cannot write the file back.
        let _saving = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = self.layout.as_ref().filter(|_| finished) {
            let _ = fs::remove_file(p);
            drop_own_settings();
        }
        std::process::exit(0)
    }
}

/// Runs `f`; a panic inside it is caught and reported as `None` (TR-13).
pub fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok()
}

/// Where the pane helper should start its program; removed before the program sees it.
const PANE_DIR: &str = "MUSTER_PANE_DIR";

fn enter_dir() {
    let wanted = std::env::var_os(PANE_DIR);
    // Test builds only: stands in for a mount that has stopped answering.
    #[cfg(debug_assertions)]
    if wanted.is_some() && wanted == std::env::var_os("MUSTER_TEST_STALL") {
        while !Path::new(&std::env::var_os("HOME").unwrap_or_default())
            .join("mount-is-back")
            .exists()
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    for dir in [wanted, std::env::var_os("HOME")].into_iter().flatten() {
        if std::env::set_current_dir(dir).is_ok() {
            return;
        }
    }
}

/// Runs in the pane process: takes the terminal, then becomes the login shell or the given program.
pub fn pane_helper(shell: Option<&str>, program: &[&str]) -> io::Error {
    // Keep only the terminal when the pane becomes a shell or command.
    close_fds::set_fds_cloexec(3, &[]);
    if let Err(e) = rustix::process::setsid() {
        return e.into();
    }
    if let Err(e) = rustix::process::ioctl_tiocsctty(io::stdin()) {
        return e.into();
    }
    enter_dir();
    match (shell, program.split_first()) {
        (Some(shell), _) => {
            let name = Path::new(shell)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sh");
            Command::new(shell)
                .arg0(format!("-{name}"))
                .env_remove(PANE_DIR)
                .exec()
        }
        (None, Some((program, args))) => {
            Command::new(program).args(args).env_remove(PANE_DIR).exec()
        }
        (None, None) => io::Error::other("nothing to run"),
    }
}

/// Creates or checks `$XDG_RUNTIME_DIR/muster` (SR-1).
pub fn prepare_dir(runtime: &Path, uid: u32) -> Result<PathBuf, String> {
    let top = fs::metadata(runtime).map_err(|e| format!("{}: {e}", runtime.display()))?;
    if !top.is_dir() || top.uid() != uid || top.mode() & 0o022 != 0 {
        return Err(format!(
            "{} must be a directory owned by you and writable only by you",
            runtime.display()
        ));
    }
    let dir = runtime.join("muster");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let md = fs::symlink_metadata(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !md.file_type().is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    if md.uid() != uid {
        return Err(format!("{} is owned by another user", dir.display()));
    }
    if md.mode() & 0o777 != 0o700 {
        return Err(format!(
            "{} must have mode 0700, has {:04o}",
            dir.display(),
            md.mode() & 0o777
        ));
    }
    Ok(dir)
}

/// Only the owner may connect (SR-2).
pub fn peer_allowed(peer_uid: u32, own_uid: u32) -> bool {
    peer_uid == own_uid && own_uid != 0
}

// Linux stat fields relative to state (field 3). The process name can contain ')'.
fn usage(pid: u32) -> Option<String> {
    let stat = stat_after_name(pid)?;
    let fields = stat.split_whitespace().collect::<Vec<_>>();
    let n = |i: usize| fields.get(i)?.parse::<u64>().ok();
    let cpu = (n(11)? + n(12)?) as f64 / rustix::param::clock_ticks_per_second() as f64;
    let rss = n(21)? * rustix::param::page_size() as u64 / 1048576;
    Some(format!("PID {pid}   CPU {cpu:.2}s   RSS {rss} MiB"))
}

fn stat_after_name(pid: u32) -> Option<String> {
    after_name(&fs::read(format!("/proc/{pid}/stat")).ok()?)
}

/// A process picks its own name, which may hold `)` or bytes that are not UTF-8.
fn after_name(stat: &[u8]) -> Option<String> {
    let end = stat.iter().rposition(|b| *b == b')')?;
    String::from_utf8(stat[end + 1..].to_vec()).ok()
}

fn parent_of(pid: u32) -> Option<u32> {
    stat_after_name(pid)?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Whether `pid` was started, however indirectly, by `ancestor` (SR-3). An accident guard only.
/// `None` when the chain cannot be followed; the caller must then refuse.
pub fn descends_from(pid: u32, ancestor: u32) -> Option<bool> {
    // An ancestor may exit during the walk; its children then have a new parent.
    if let Some(known) = (0..3).find_map(|_| walk(pid, ancestor, parent_of)) {
        return Some(known);
    }
    // With hidepid, processes of other users, such as a login daemon, are never visible.
    let hidden = parent_of(1).is_none();
    (hidden && pid != 0 && parent_of(pid).is_some()).then_some(false)
}

fn walk(mut pid: u32, ancestor: u32, parent: impl Fn(u32) -> Option<u32>) -> Option<bool> {
    for _ in 0..64 {
        if pid == ancestor {
            return Some(true);
        }
        match parent(pid)? {
            0 => return Some(false),
            p => pid = p,
        }
    }
    None
}

/// Pane shells by pid, with the flag that says the pid is still theirs.
static CHILDREN: Mutex<Vec<(u32, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// Collects every exited child. As subreaper the server also inherits orphans, so this
/// is the only place that waits; a reaped pane's flag is cleared before its pid can be reused.
fn reap() {
    let mut children = CHILDREN.lock().unwrap_or_else(|e| e.into_inner());
    while let Ok(Some((pid, _))) = rustix::process::wait(rustix::process::WaitOptions::NOHANG) {
        let pid = pid.as_raw_nonzero().get() as u32;
        children.retain(|(p, alive)| {
            if *p == pid {
                alive.store(false, Ordering::SeqCst);
            }
            *p != pid
        });
    }
}

fn save_theme(uid: u32, preset: usize) -> Result<Config, String> {
    let path = Config::path().ok_or("no config directory")?;
    if path.is_symlink() {
        return Err("config is a symlink, edit its target manually".into());
    }
    let old = config::read_own_or_missing(&path, uid)?;
    let text = old.as_deref().unwrap_or_default();
    Config::parse(text)?;
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| e.to_string())?;
    let item = &mut doc["theme"]["preset"];
    let mut value = toml_edit::Value::from(config::PRESETS[preset]);
    if let Some(previous) = item.as_value() {
        *value.decor_mut() = previous.decor().clone();
    }
    *item = toml_edit::Item::Value(value);
    let updated = doc.to_string();
    if updated.len() as u64 > config::MAX_OWN_FILE {
        return Err("config too large".into());
    }
    let parsed = Config::parse(&updated)?;
    let dir = path.parent().ok_or("no config directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(updated.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        if path.is_symlink() || config::read_own_or_missing(&path, uid)? != old {
            return Err("config changed while saving".into());
        }
        fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(parsed)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn load_config(uid: u32) -> Result<Config, String> {
    let Some(p) = Config::path() else {
        return Ok(Config::default());
    };
    Config::load(&p, uid)
}

/// Where a session keeps its layout and, when it was started fresh, its settings.
pub fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            Some(
                PathBuf::from(std::env::var_os("HOME")?)
                    .join(".local")
                    .join("state"),
            )
        })?;
    Some(base.join("muster"))
}

pub fn layout_path(session: &str) -> Option<PathBuf> {
    Some(state_dir()?.join(format!("{session}.layout.toml")))
}

/// Present while a session has settings of its own (NS-34).
fn fresh_mark(session: &str) -> Option<PathBuf> {
    Some(state_dir()?.join(format!("{session}.fresh")))
}

pub fn is_fresh(session: &str) -> bool {
    fresh_mark(session).is_some_and(|p| p.is_file())
}

/// A restored fresh session stays fresh. A mark without a layout is left over and is dropped.
fn use_own_settings(session: &str, fresh: bool) -> Result<(), String> {
    let (Some(mark), Some(layout)) = (fresh_mark(session), layout_path(session)) else {
        return if fresh {
            Err("no state directory".into())
        } else {
            Ok(())
        };
    };
    if !fresh && !layout.exists() {
        let _ = fs::remove_file(&mark);
    }
    if fresh {
        write_private(&mark, "").map_err(|e| e.to_string())?;
    }
    if mark.is_file() {
        let _ = config::OWN_SETTINGS.set(mark.with_extension("settings"));
    }
    Ok(())
}

fn drop_own_settings() {
    if let Some(dir) = config::OWN_SETTINGS.get() {
        let _ = fs::remove_file(dir.join("config.toml"));
        let _ = fs::remove_dir(dir);
        let _ = fs::remove_file(dir.with_extension("fresh"));
    }
}

/// Read the same owner-checked layout as startup without creating a session.
pub fn preview_layout(session: &str) -> Result<String, String> {
    if !muster_proto::valid_name(session) {
        return Err("Invalid session name".into());
    }
    let path = layout_path(session).ok_or("Missing state directory")?;
    let text = config::read_own(&path, rustix::process::getuid().as_raw())?;
    let mut lines = Vec::new();
    for (name, tabs) in config::parse_layout(&text)? {
        lines.push(name);
        for (i, t) in tabs.iter().enumerate() {
            lines.push(format!(
                "  {} {}",
                i + 1,
                t.name.as_deref().unwrap_or("shell")
            ));
            for pane in t
                .saved
                .as_ref()
                .map_or(std::slice::from_ref(t), |s| s.panes.as_slice())
            {
                let detail = if let Some(h) = &pane.host {
                    format!("SSH {h} (manual)")
                } else if let Some(dir) = &pane.dir {
                    format!("{:?}", dir)
                } else {
                    "local shell".into()
                };
                lines.push(format!("    {detail}"));
            }
        }
    }
    Ok(lines.join("\n"))
}

fn write_private(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        let _ = fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir);
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, path)
}

/// Replaces the saved layout only with one that can be read back.
fn save_layout(path: &Path, text: &str) -> Result<(), String> {
    if text.len() as u64 > config::MAX_OWN_FILE {
        return Err("too large".into());
    }
    config::parse_layout(text)?;
    write_private(path, text).map_err(|e| e.to_string())
}

type Layout = Vec<(String, Vec<config::TabSpec>)>;

/// Read without the state lock; `None` when there is nothing to restore.
fn saved_layout(sh: &Shared) -> Option<Result<Layout, String>> {
    if sh.lock().restored {
        return None;
    }
    match config::read_own_or_missing(sh.layout.as_ref()?, sh.uid) {
        Ok(None) => None,
        Ok(Some(text)) => Some(config::parse_layout(&text)),
        Err(e) => Some(Err(e)),
    }
}

/// Brings the saved workspaces back once, before the first request adds its own (FR-3).
fn restore_saved(
    sh: &Arc<Shared>,
    g: &mut Inner,
    saved: Option<Result<Layout, String>>,
) -> Option<String> {
    if std::mem::replace(&mut g.restored, true) {
        return None;
    }
    let mut problem = None;
    match saved? {
        Err(e) => problem = Some(e),
        Ok(spaces) => {
            for (name, tabs) in spaces {
                let made = g
                    .state
                    .add_workspace(&name, &tabs, true, &mut |st, l| spawn_pane(sh, st, l));
                if let Err(e) = made {
                    problem = Some(format!("{name}: {e}"));
                }
            }
            g.state.ws = 0;
        }
    }
    g.hold_layout = problem.is_some();
    problem
}

/// Moves a layout that did not come back whole out of the way of the next save.
fn keep_layout(sh: &Shared, g: &mut Inner, problem: &str) {
    let Some(path) = &sh.layout else { return };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let copy = path.with_extension(format!("toml.saved-{stamp}"));
    eprintln!("muster: saved layout not restored: {problem}");
    g.state.message = Some(match fs::rename(path, &copy) {
        Ok(()) => {
            g.hold_layout = false;
            format!("layout not fully restored, kept as {}", copy.display())
        }
        Err(e) => format!("layout not restored and saving is off: {e}"),
    });
    g.dirty = true;
}

/// Scrollback is pane text; a modeline in it must not set options in the editor.
fn no_modelines(program: &mut Vec<String>) {
    let name = program
        .first()
        .and_then(|p| p.rsplit('/').next())
        .unwrap_or_default();
    if matches!(name, "vi" | "vim" | "nvim" | "view" | "gvim" | "vim.tiny") {
        program.extend(["--cmd".to_string(), "set nomodeline".to_string()]);
    }
}

/// Opens the focused pane's scrollback in the user's editor, from a private file that is removed afterwards.
fn edit_scrollback(sh: &Arc<Shared>, st: &mut State) -> Result<(), String> {
    let text = st.scrollback_text().ok_or("there is no pane")?;
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .ok_or("set EDITOR to use this")?;
    let mut program: Vec<String> = editor.split_whitespace().map(String::from).collect();
    // The socket's own name keeps sessions apart; creation fails rather than reuse a file.
    let stem = sh
        .sock
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("default");
    let path = sh.sock.with_file_name(format!(
        "{stem}-scrollback-{}-{}.txt",
        std::process::id(),
        sh.next_pane.fetch_add(1, Ordering::SeqCst)
    ));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    no_modelines(&mut program);
    program.push(path.display().to_string());
    let launch = Launch {
        program: Some(program),
        cleanup: Some(path.clone()),
        ..Launch::default()
    };
    st.open_tab(launch, Some("scrollback".into()), &mut |st, l| {
        spawn_pane(sh, st, l)
    })
    .inspect_err(|_| {
        let _ = fs::remove_file(&path);
    })
}

/// Reads a workspace file. Done before the state lock is taken.
pub fn preview_workspace(name: &str) -> Result<String, String> {
    let (title, tabs) = read_workspace(rustix::process::getuid().as_raw(), name, None)?;
    let mut out = vec![format!("{title} ({} tabs)", tabs.len())];
    for (i, t) in tabs.iter().enumerate() {
        let panes = t
            .saved
            .as_ref()
            .map_or(std::slice::from_ref(t), |s| s.panes.as_slice());
        out.push(format!(
            "{}  {} ({} panes)",
            i + 1,
            t.name.as_deref().unwrap_or("shell"),
            panes.len()
        ));
        for p in panes {
            let target = if let Some(h) = &p.host {
                format!("SSH {h}")
            } else {
                p.dir
                    .as_deref()
                    .map_or("local shell".into(), |d| format!("{d:?}"))
            };
            out.push(format!(
                "    {}  {target}",
                p.name.as_deref().unwrap_or("shell")
            ));
        }
    }
    Ok(out.join("\n"))
}

fn read_workspace(
    uid: u32,
    name: &str,
    peer: Option<u32>,
) -> Result<(String, Vec<config::TabSpec>), String> {
    if !valid_name(name) {
        return Err("not a workspace name".into());
    }
    let path = Config::path()
        .ok_or("HOME is not set")?
        .with_file_name("workspaces")
        .join(format!("{name}.toml"));
    let text = config::read_own(&path, uid)?;
    // Only the process that showed the preview may ask for cluster reads.
    if peer.is_some_and(|pid| name == format!("incident-{pid}")) {
        return incident::parse(&text);
    }
    let (title, tabs) =
        config::parse_workspace(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((title.unwrap_or_else(|| name.to_string()), tabs))
}

pub fn run(session: &str, fresh: bool) -> Result<(), String> {
    if !valid_name(session) {
        return Err("not a session name".into());
    }
    let uid = rustix::process::getuid();
    if uid.is_root() {
        return Err("muster does not run as root".into());
    }
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| format!("cannot disable core dumps: {e}"))?;
    let _ = rustix::process::setsid();
    // Orphaned pane processes become our children again, so the SR-3 check still sees them.
    rustix::process::set_child_subreaper(rustix::process::Pid::from_raw(1))
        .map_err(|e| e.to_string())?;
    std::thread::spawn(|| {
        loop {
            reap();
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let own_pid = std::process::id();
    rustix::process::umask(Mode::from_raw_mode(0o077));
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    let dir = prepare_dir(&runtime, uid.as_raw())?;
    let sock = session_socket(&runtime, session);
    // Held for the server's life, so two starting servers cannot remove each other's socket.
    let lock = File::create(dir.join(format!("{session}.lock"))).map_err(|e| e.to_string())?;
    if rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
        return Err("a server is already running".into());
    }
    use_own_settings(session, fresh)?;
    let _ = fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).map_err(|e| format!("{}: {e}", sock.display()))?;
    fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    let (mut config, mut problem) = match load_config(uid.as_raw()) {
        Ok(c) => (c, None),
        Err(e) => {
            eprintln!("muster: config ignored: {e}");
            (Config::default(), Some(format!("config ignored: {e}")))
        }
    };
    match inventory::load_all() {
        Ok(inv) => (config.inventory, config.local_clusters) = inv,
        Err(e) => problem = Some(format!("inventory ignored: {e}")),
    }
    let mut state = State::new(config);
    state.message = problem;
    let sh = Arc::new(Shared {
        inner: Mutex::new(Inner {
            state,
            client: None,
            generation: 0,
            dirty: false,
            full: false,
            bell: false,
            restored: false,
            hold_layout: false,
        }),
        wake: Condvar::new(),
        render_waiting: AtomicBool::new(false),
        waiting: AtomicUsize::new(0),
        connections: AtomicUsize::new(0),
        next_pane: AtomicU64::new(1),
        uid: uid.as_raw(),
        clipboard: clipboard::Clipboard::start(),
        layout: layout_path(session),
        saving: Mutex::new(()),
        sock,
        _lock: lock,
    });
    {
        let sh = sh.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let mut g = sh.lock();
                if g.state.settle_activity() {
                    g.dirty = true;
                    drop(g);
                    sh.wake.notify_all();
                }
            }
        });
    }
    if let Some(path) = sh.layout.clone() {
        let sh = sh.clone();
        std::thread::spawn(move || {
            let mut last = String::new();
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let text = {
                    let mut g = sh.lock();
                    if g.hold_layout {
                        continue;
                    }
                    g.state.layout_text()
                };
                if text.is_empty() || text == last {
                    continue;
                }
                let result = {
                    let _saving = sh.saving.lock().unwrap_or_else(|e| e.into_inner());
                    save_layout(&path, &text)
                };
                // A failed save is retried when the layout next changes.
                last = text;
                if let Err(e) = result {
                    eprintln!("muster: layout not saved: {e}");
                    let mut g = sh.lock();
                    g.state.message = Some(format!("layout not saved: {e}"));
                    g.dirty = true;
                    drop(g);
                    sh.wake.notify_all();
                }
            }
        });
    }
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let allowed = rustix::net::sockopt::socket_peercred(&stream)
            .map(|c| {
                peer_allowed(c.uid.as_raw(), uid.as_raw())
                    && descends_from(c.pid.as_raw_nonzero().get() as u32, own_pid) == Some(false)
            })
            .unwrap_or(false);
        if !allowed || sh.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            if allowed {
                sh.connections.fetch_sub(1, Ordering::SeqCst);
            }
            continue;
        }
        let sh = sh.clone();
        std::thread::spawn(move || {
            // A fault while serving one client must still give its slot back.
            guarded(|| handle(&sh, stream));
            sh.connections.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

fn spawn_pane(sh: &Arc<Shared>, st: &State, launch: Launch) -> io::Result<PaneRt> {
    let (cols, rows) = (st.area().w, st.area().h);
    if launch.dormant {
        let master = std::os::fd::OwnedFd::from(File::open("/dev/null")?);
        let (input, _) = queue::channel(1);
        let id = sh.next_pane.fetch_add(1, Ordering::SeqCst);
        let term = Pane::new(cols, rows, st.config.scrollback);
        return Ok(PaneRt {
            id,
            term,
            master,
            input,
            title: String::new(),
            pid: 0,
            alive: Arc::new(AtomicBool::new(false)),
            status: Status::Unknown,
            status_since: Instant::now(),
            host: launch.host,
            dead: true,
            active: false,
            last_output: Instant::now(),
            name: None,
            dir: None,
            snapshot: false,
        });
    }
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    tcsetwinsize(
        &master,
        Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )?;
    let slave = rustix::fs::open(
        &name,
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| "/bin/sh".into());
    // /proc/self/exe still names the running binary after an upgrade replaces the file.
    let mut cmd = Command::new("/proc/self/exe");
    match (&launch.host, &launch.program) {
        (None, Some(program)) => {
            cmd.arg("__pane").arg("exec").args(program);
        }
        (Some(host), _) => {
            let args = if let Some(m) = st.config.inventory.get(host) {
                m.command(&st.config.ssh)
            } else {
                ssh::command(&st.config.ssh, host)
            }
            .ok_or_else(|| io::Error::other("no ssh program found, or not a host name"))?;
            cmd.arg("__pane").arg("exec");
            if st.config.inventory.contains_key(host) {
                let stamp = inventory::stamp(&st.config.inventory, host);
                cmd.args(["/proc/self/exe", "__connect", host, &stamp]);
            }
            cmd.args(args);
        }
        (None, None) => {
            cmd.arg("__pane").arg("shell").arg(&shell);
        }
    }
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if SCRUB_ENV.contains(&k.as_str()) || SCRUB_PREFIX.iter().any(|p| k.starts_with(p)) {
            cmd.env_remove(&k);
        }
    }
    for (k, v) in &st.env {
        if CLIENT_ENV.contains(&k.as_str()) {
            cmd.env(k, v);
        }
    }
    cmd.env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("MUSTER", "1")
        .env("MUSTER_SERVER_VERSION", env!("CARGO_PKG_VERSION"));
    // The pane process goes there itself: a dead mount must stall that pane, not the server.
    let dir = launch
        .cwd
        .clone()
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    match &dir {
        Some(dir) => cmd.env(PANE_DIR, dir),
        None => cmd.env_remove(PANE_DIR),
    };
    // Held across the spawn so the reaper cannot collect the shell before it is registered.
    let mut children = CHILDREN.lock().unwrap_or_else(|e| e.into_inner());
    let child = cmd
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave))
        .spawn()?;
    let (id, pid) = (sh.next_pane.fetch_add(1, Ordering::SeqCst), child.id());
    let alive = Arc::new(AtomicBool::new(true));
    children.push((pid, alive.clone()));
    drop((children, child));

    let (input, rx) = queue::channel(256);
    let mut writer = File::from(master.try_clone()?);
    std::thread::spawn(move || {
        for chunk in rx {
            if writer.write_all(&chunk.bytes).is_err() {
                break;
            }
        }
    });

    let mut reader = File::from(master.try_clone()?);
    let replies = input.clone();
    let sh = sh.clone();
    let cleanup = launch.cleanup.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 16384];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let mut g = sh.lock();
            let Some(p) = g.state.pane_mut(id) else { break };
            let Some(reply) = guarded(|| {
                // Test builds only: lets a test make this pane's parser fail (TR-13).
                #[cfg(debug_assertions)]
                if std::env::var_os("MUSTER_TEST_FAULT").is_some()
                    && buf[..n].windows(13).any(|w| w == b"INJECT--FAULT")
                {
                    panic!("injected parser fault");
                }
                p.term.feed(&buf[..n])
            }) else {
                eprintln!("muster: pane {id}: parser fault, closing the pane");
                p.hang_up();
                break;
            };
            let notes = std::mem::take(&mut p.term.notes);
            let noted = g.state.note(id, notes);
            g.bell |= noted.bell;
            if noted.redraw || noted.bell || g.state.visible(id) {
                g.dirty = true;
            }
            drop(g);
            sh.wake.notify_all();
            if !reply.is_empty() {
                let _ = replies.try_send(reply);
            }
            // A pane that floods output must not keep the lock from keys, drawing or other panes.
            if sh.waiting.load(Ordering::SeqCst) > 0 || sh.render_waiting.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        drop((reader, replies));
        if let Some(file) = &cleanup {
            let _ = fs::remove_file(file);
        }
        let mut g = sh.lock();
        let ssh = g.state.pane_died(id);
        if ssh && g.state.config.ssh_alerts && g.state.config.bell && !g.state.visible(id) {
            g.bell = true;
            g.state.message = Some("background SSH session ended".into());
        }
        let empty = !ssh && g.state.remove_pane(id);
        g.dirty = true;
        g.full = true;
        drop(g);
        sh.wake.notify_all();
        if empty {
            sh.stop()
        }
    });

    let mut term = Pane::new(cols, rows, st.config.scrollback);
    term.set_kitty(st.kitty);
    term.palette = st.palette;
    Ok(PaneRt {
        id,
        term,
        master,
        input,
        title: String::new(),
        pid,
        alive,
        status: Status::Unknown,
        status_since: Instant::now(),
        host: launch.host,
        dead: false,
        active: false,
        last_output: Instant::now(),
        name: None,
        dir,
        snapshot: false,
    })
}

fn send_to_clipboard(sh: &Shared, text: String) {
    let mut g = sh.lock();
    match clipboard::helper(&g.state.config.clipboard, &g.state.env) {
        Some(command) => sh.clipboard.submit(clipboard::Job {
            command,
            env: g.state.env.clone(),
            text,
        }),
        None => {
            g.state.message = Some("no clipboard tool found; install wl-clipboard or xclip, or set clipboard in the config".into());
            g.dirty = true;
        }
    }
}

fn attach(sh: &Arc<Shared>, conn: &Arc<Conn>, hello: &Hello) -> Option<u64> {
    let saved = saved_layout(sh);
    let mut g = sh.lock();
    let old = g.client.take();
    g.generation += 1;
    g.client = Some(conn.clone());
    let d = Palette::default();
    let st = &mut g.state;
    st.size = (hello.cols, hello.rows);
    st.kitty = hello.kitty;
    st.show_fleet = hello.show_fleet;
    if hello.show_fleet {
        st.sidebar = true;
    }
    st.palette = Palette {
        fg: hello.fg.unwrap_or(d.fg),
        bg: hello.bg.unwrap_or(d.bg),
    };
    st.env = hello.env.clone();
    st.awaiting_key = false;
    st.cancel_clipboard();
    st.end_drag();
    let problem = restore_saved(sh, &mut g, saved);
    let st = &mut g.state;
    if let Err(e) = st.ensure_first(&mut |st, cwd| spawn_pane(sh, st, cwd)) {
        g.hold_layout = true;
        drop(g);
        let _ = conn.send(&ServerMsg::Detached(format!("cannot start the shell: {e}")));
        sh.stop()
    }
    let (kitty, palette) = (st.kitty, st.palette);
    for pane in st
        .workspaces
        .iter_mut()
        .flat_map(|w| w.tabs.iter_mut())
        .flat_map(|t| t.panes.iter_mut())
    {
        pane.term.set_kitty(kitty);
        pane.term.palette = palette;
    }
    st.relayout();
    if let Some(e) = problem {
        keep_layout(sh, &mut g, &e);
    }
    g.dirty = true;
    g.full = true;
    let generation = g.generation;
    drop(g);
    // Told after the lock is released: a client that has stopped reading cannot stall the panes.
    if let Some(old) = old {
        let _ = old.send(&ServerMsg::Detached("another client attached".into()));
        old.close();
    }
    Some(generation)
}

fn handle(sh: &Arc<Shared>, mut stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let hello = match read_body(&mut stream)
        .ok()
        .and_then(|b| ClientMsg::decode(&b).ok())
    {
        Some(ClientMsg::Hello(h)) => h,
        Some(ClientMsg::KillServer) => sh.stop(),
        Some(ClientMsg::List) => {
            let text = sh.lock().state.listing();
            let _ = stream.write_all(&ServerMsg::Info(text).encode());
            return;
        }
        Some(ClientMsg::Open { name, env }) => {
            let peer = rustix::net::sockopt::socket_peercred(&stream)
                .map(|c| c.pid.as_raw_nonzero().get() as u32);
            let spec = read_workspace(sh.uid, &name, peer.ok());
            let uses_inventory = spec.as_ref().is_ok_and(|(_, tabs)| {
                tabs.iter().any(|t| {
                    let panes = t
                        .saved
                        .as_ref()
                        .map_or(std::slice::from_ref(t), |s| s.panes.as_slice());
                    panes
                        .iter()
                        .any(|p| p.host.as_deref().is_some_and(inventory::qualified))
                })
            });
            let disk = uses_inventory.then(inventory::load);
            let saved = saved_layout(sh);
            let mut g = sh.lock();
            let spec = if disk.is_some_and(|r| r.as_ref() != Ok(&g.state.config.inventory)) {
                Err("inventory changed or invalid, check and reload with Ctrl+B R".into())
            } else {
                spec
            };
            if g.state.env.is_empty() {
                g.state.env = env;
            }
            let problem = restore_saved(sh, &mut g, saved);
            let opened = spec.and_then(|(title, tabs)| {
                let count = g
                    .state
                    .add_workspace(&title, &tabs, false, &mut |st, l| spawn_pane(sh, st, l))?;
                Ok(format!("opened {title} with {count} tabs"))
            });
            if g.state.workspaces.is_empty() {
                // Nothing runs yet, so the next request may try the saved layout again.
                g.restored = false;
                g.hold_layout = false;
            } else if let Some(e) = problem {
                keep_layout(sh, &mut g, &e);
            }
            let reply = opened.unwrap_or_else(|e: String| format!("error: {e}"));
            g.dirty = true;
            g.full = true;
            drop(g);
            sh.wake.notify_all();
            let _ = stream.write_all(&ServerMsg::Info(reply).encode());
            return;
        }
        _ => return,
    };
    if stream
        .write_all(&ServerMsg::Hello { version: VERSION }.encode())
        .is_err()
        || hello.version != VERSION
    {
        return;
    }
    let _ = stream.set_read_timeout(None);
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let conn = Arc::new(Conn(Mutex::new(writer)));
    let Some(my_gen) = attach(sh, &conn, &hello) else {
        return;
    };
    sh.wake.notify_all();
    {
        let (sh, conn) = (sh.clone(), conn.clone());
        std::thread::spawn(move || render(&sh, &conn, my_gen));
    }
    // Bounded, so a peer that sends faster than it is served waits instead of filling memory.
    let (tx, rx) = sync_channel(32);
    std::thread::spawn(move || {
        while let Some(m) = read_body(&mut stream)
            .ok()
            .and_then(|b| ClientMsg::decode(&b).ok())
        {
            if tx.send(m).is_err() {
                break;
            }
        }
    });

    // Coalesce resize bursts. Hidden histories can take several milliseconds
    // each to reflow, so yield the state lock between tabs.
    let (resize_tx, resize_rx) = sync_channel(1);
    let background = Arc::clone(sh);
    std::thread::spawn(move || {
        while resize_rx.recv().is_ok() {
            'settle: loop {
                match resize_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(()) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                for i in 0.. {
                    if resize_rx.try_recv().is_ok() {
                        continue 'settle;
                    }
                    let mut g = background.lock();
                    if g.generation != my_gen {
                        return;
                    }
                    if !g.state.resize_tab(i) {
                        break 'settle;
                    }
                    drop(g);
                    std::thread::yield_now();
                }
            }
        }
    });
    let mut parser = Input::new(sh.lock().state.config.prefix_byte());
    let mut scroll_at: Option<Instant> = None;
    let mut searching = false;
    'client: loop {
        let wait = if parser.has_pending() {
            Some(KEY_PAUSE)
        } else if searching {
            Some(Duration::ZERO)
        } else {
            scroll_at.map(|t| t.saturating_duration_since(Instant::now()))
        };
        let msg = if let Some(wait) = wait {
            match rx.recv_timeout(wait) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };
        let tokens = match msg {
            None => parser.flush(),
            Some(ClientMsg::Input(b)) => parser.feed(&b),
            Some(ClientMsg::Resize { cols, rows }) => {
                let mut g = sh.lock();
                if g.generation != my_gen {
                    break;
                }
                g.state.size = (cols, rows);
                g.state.resize_visible();
                let _ = resize_tx.try_send(());
                g.dirty = true;
                g.full = true;
                drop(g);
                sh.wake.notify_all();
                continue;
            }
            Some(ClientMsg::KillServer) => sh.stop(),
            Some(ClientMsg::List | ClientMsg::Hello(_) | ClientMsg::Open { .. }) => break,
        };
        let effects = {
            let mut g = sh.lock();
            if g.generation != my_gen {
                break;
            }
            let fx = g
                .state
                .on_tokens(tokens, &mut |st, cwd| spawn_pane(sh, st, cwd));
            let now = Instant::now();
            searching = g.state.search_step();
            if scroll_at.is_some_and(|t| t <= now) {
                g.state.edge_scroll();
                scroll_at = None;
            }
            scroll_at = g.state.edge().map(|_| scroll_at.unwrap_or(now + EDGE_STEP));
            g.dirty = true;
            fx
        };
        let more = !effects.is_empty();
        for e in effects {
            match e {
                Effect::Detach => {
                    let _ = conn.send(&ServerMsg::Detached("detached".into()));
                    break 'client;
                }
                Effect::Stop => sh.stop(),
                Effect::SaveTheme(index) => {
                    let result = save_theme(sh.uid, index);
                    let mut g = sh.lock();
                    g.state.message = Some(match result {
                        Ok(config) => {
                            g.state.config.preset = config.preset;
                            g.state.config.themes = config.themes;
                            format!("theme saved: {}", config::PRESETS[index])
                        }
                        Err(e) => format!("theme not saved: {e}"),
                    });
                    g.full = true;
                    g.dirty = true;
                }
                Effect::Reload => {
                    let loaded = load_config(sh.uid).and_then(|mut c| {
                        (c.inventory, c.local_clusters) = inventory::load_all()?;
                        Ok(c)
                    });
                    let mut g = sh.lock();
                    match loaded {
                        Ok(c)
                            if g.state
                                .workspaces
                                .iter()
                                .flat_map(|w| &w.tabs)
                                .flat_map(|t| &t.panes)
                                .filter_map(|p| p.host.as_ref())
                                .any(|h| g.state.config.inventory.get(h) != c.inventory.get(h)) =>
                        {
                            g.state.message = Some(
                                "close affected SSH panes before changing their inventory".into(),
                            );
                        }
                        Ok(c) => {
                            parser.set_prefix(c.prefix_byte());
                            g.state.apply_config(c);
                            g.state.message = Some("config reloaded".into());
                        }
                        Err(e) => g.state.message = Some(e),
                    }
                    g.full = true;
                }
                Effect::Copy(text) => send_to_clipboard(sh, text),
                Effect::OpenLink(url) => {
                    let mut g = sh.lock();
                    let started = clipboard::opener(&g.state.config.opener)
                        .is_some_and(|c| clipboard::open(c, &g.state.env, url));
                    if !started {
                        g.state.message = Some("no program to open links; install xdg-utils or set opener in the config".into());
                    }
                }
                Effect::Inspect(id, pid) => {
                    let msg = usage(pid).unwrap_or_else(|| "process unavailable".into());
                    let mut g = sh.lock();
                    if g.state
                        .focused()
                        .is_some_and(|p| p.id == id && p.foreground() == Some(pid))
                    {
                        g.state.message = Some(msg);
                        g.dirty = true;
                    }
                }
                Effect::PickHost => {
                    let all = ssh::hosts();
                    sh.lock().state.show_hosts(all);
                }
                Effect::EditScrollback => {
                    let mut g = sh.lock();
                    if let Err(e) = edit_scrollback(sh, &mut g.state) {
                        g.state.message = Some(e);
                    }
                    g.full = true;
                }
            }
        }
        if more {
            // A frame may have been drawn since the effects began.
            sh.lock().dirty = true;
        }
        sh.wake.notify_all();
    }
    let mut g = sh.lock();
    if g.generation == my_gen {
        g.client = None;
        g.state.cancel_clipboard();
        g.generation += 1;
    }
    drop(g);
    conn.close();
    sh.wake.notify_all();
}

fn next_screen(sh: &Shared, my_gen: u64) -> Option<(compose::Screen, bool, bool)> {
    sh.render_waiting.store(true, Ordering::Relaxed);
    let mut g = sh.lock();
    sh.render_waiting.store(false, Ordering::Relaxed);
    loop {
        if g.generation != my_gen {
            return None;
        }
        if g.dirty {
            break;
        }
        // A frame a pane opened and never closed is shown when its time is up (TR-23).
        let now = Instant::now();
        let due = g
            .state
            .tab()
            .into_iter()
            .flat_map(|t| t.panes.iter())
            .filter_map(|p| p.term.sync_deadline())
            .min();
        g = match due {
            Some(at) if at <= now => {
                if let Some(t) = g.state.tab_mut() {
                    for p in t
                        .panes
                        .iter_mut()
                        .filter(|p| p.term.sync_deadline().is_some_and(|d| d <= now))
                    {
                        p.term.end_sync();
                    }
                }
                g.dirty = true;
                g
            }
            Some(at) => {
                sh.wake
                    .wait_timeout(g, at - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            }
            None => sh.wake.wait(g).unwrap_or_else(|e| e.into_inner()),
        };
    }
    g.dirty = false;
    let full = std::mem::take(&mut g.full);
    let bell = std::mem::take(&mut g.bell);
    // A fault while drawing must not end the client's updates (TR-13); that frame is skipped.
    let screen = guarded(|| compose(&g.state)).unwrap_or_else(|| {
        eprintln!("muster: fault while drawing a frame");
        compose::Screen {
            lines: Vec::new(),
            cursor: (0, 0),
            shape: muster_proto::Shape::Block,
            modes: 0,
            kitty: 0,
        }
    });
    Some((screen, full, bell))
}

fn render(sh: &Shared, conn: &Conn, my_gen: u64) {
    let mut last: Vec<Vec<Cell>> = Vec::new();
    let mut last_meta = None;
    while let Some((screen, full, bell)) = next_screen(sh, my_gen) {
        let (rows, cols) = (screen.lines.len(), screen.lines.first().map_or(0, Vec::len));
        if rows == 0 || cols == 0 {
            continue;
        }
        let resized = last.len() != rows || last.first().map(Vec::len) != Some(cols);
        let lines: Vec<(u16, Vec<Cell>)> = screen
            .lines
            .iter()
            .enumerate()
            .filter(|(y, l)| full || resized || last[*y] != **l)
            .map(|(y, l)| (y as u16, l.clone()))
            .collect();
        let meta = (screen.cursor, screen.shape, screen.modes, screen.kitty);
        if lines.is_empty() && last_meta == Some(meta) && !bell {
            continue;
        }
        let frame = Frame {
            cols: cols as u16,
            rows: rows as u16,
            lines,
            cursor: screen.cursor,
            shape: screen.shape,
            modes: screen.modes,
            kitty: screen.kitty,
            bell,
        };
        if conn.send(&ServerMsg::Frame(frame)).is_err() {
            conn.close();
            return;
        }
        last = screen.lines;
        last_meta = Some(meta);
        // Let the first key echo follow a resize without waiting a frame.
        if !resized {
            std::thread::sleep(FRAME_GAP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("muster-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o700)).unwrap();
        d
    }

    #[test]
    fn sr_01_creates_private_directory() {
        let t = tmp("create");
        let uid = rustix::process::getuid().as_raw();
        let d = prepare_dir(&t, uid).unwrap();
        assert_eq!(fs::metadata(&d).unwrap().mode() & 0o777, 0o700);
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn sr_01_rejects_loose_mode_wrong_owner_and_missing_parent() {
        let t = tmp("reject");
        let uid = rustix::process::getuid().as_raw();
        fs::create_dir(t.join("muster")).unwrap();
        for mode in [0o755, 0o750, 0o701, 0o770] {
            fs::set_permissions(t.join("muster"), fs::Permissions::from_mode(mode)).unwrap();
            assert!(prepare_dir(&t, uid).is_err(), "{mode:o}");
        }
        fs::set_permissions(t.join("muster"), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(prepare_dir(&t, uid).is_ok());
        assert!(prepare_dir(&t, uid + 1).is_err());
        assert!(prepare_dir(&t.join("missing"), uid).is_err());
        for mode in [0o777, 0o770, 0o702] {
            fs::set_permissions(&t, fs::Permissions::from_mode(mode)).unwrap();
            assert!(prepare_dir(&t, uid).is_err(), "parent {mode:o}");
        }
        fs::set_permissions(&t, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(t.join("muster")).unwrap();
        std::os::unix::fs::symlink("/tmp", t.join("muster")).unwrap();
        assert!(prepare_dir(&t, uid).is_err());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn tr_13_a_fault_in_one_pane_is_contained() {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let r: Option<u8> = guarded(|| panic!("injected parser fault"));
        std::panic::set_hook(hook);
        assert_eq!(r, None);
        assert_eq!(guarded(|| 7), Some(7));
    }

    #[test]
    fn fr_26_vim_is_told_to_ignore_modelines_and_other_editors_get_no_flag() {
        for (editor, flagged) in [
            ("vim", true),
            ("/usr/bin/nvim", true),
            ("vi -u NONE", true),
            ("nano", false),
            ("/opt/vim/bin/code --wait", false),
            ("", false),
        ] {
            let mut program: Vec<String> = editor.split_whitespace().map(String::from).collect();
            let before = program.len();
            no_modelines(&mut program);
            assert_eq!(program.len() > before, flagged, "{editor}");
            if flagged {
                assert_eq!(program[before..], ["--cmd", "set nomodeline"]);
            }
        }
    }

    #[test]
    fn sr_03_descendants_are_recognised() {
        let me = std::process::id();
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 5 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        assert_eq!(descends_from(child.id(), me), Some(true));
        assert_eq!(descends_from(grandchild, me), Some(true));
        assert_eq!(descends_from(me, me), Some(true));
        assert_eq!(descends_from(1, me), Some(false));
        assert_eq!(descends_from(me, child.id()), Some(false));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn ns_29_an_unknown_ancestry_is_not_an_unrelated_one() {
        let me = std::process::id();
        assert_eq!(descends_from(u32::MAX - 1, me), None);
        let mut gone = std::process::Command::new("/bin/true").spawn().unwrap();
        gone.wait().unwrap();
        assert_eq!(descends_from(gone.id(), me), None);
        assert_eq!(walk(9, 5, |p| (p != 7).then_some(p - 1)), None);
        assert_eq!(walk(9, 5, |p| Some(p - 1)), Some(true));
        assert_eq!(walk(4, 5, |p| Some(p - 1)), Some(false));
        assert_eq!(walk(9, 5, |p| Some(p + 1)), None);
        assert_eq!(after_name(b"7 (a) \xff) S 3 1").unwrap().trim(), "S 3 1");
        assert_eq!(after_name(b"garbage"), None);
    }

    #[test]
    fn sr_02_rejects_other_uid() {
        assert!(peer_allowed(1000, 1000));
        assert!(!peer_allowed(1001, 1000));
        assert!(!peer_allowed(0, 1000));
        assert!(!peer_allowed(0, 0));
    }
}
