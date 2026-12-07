//! The muster server: owns the pane, enforces who may connect.

#![forbid(unsafe_code)]

use muster_proto::{Cell, ClientMsg, Frame, Hello, ServerMsg, VERSION, read_body, socket_path};
use muster_term::{Palette, Pane, Snapshot};
use rustix::fs::{Mode, OFlags};
use rustix::process::DumpableBehavior;
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SCROLLBACK: usize = 10_000;
const MAX_CONNECTIONS: usize = 8;
const FRAME_GAP: Duration = Duration::from_millis(8);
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

struct PaneRt {
    term: Pane,
    master: OwnedFd,
    input: SyncSender<Vec<u8>>,
}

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

#[derive(Default)]
struct Inner {
    pane: Option<PaneRt>,
    client: Option<Arc<Conn>>,
    generation: u64,
    dirty: bool,
    full: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    render_waiting: AtomicBool,
    connections: AtomicUsize,
    sock: PathBuf,
    _lock: File,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stop(&self) -> ! {
        let client = self.lock().client.take();
        if let Some(c) = client {
            let _ = c.send(&ServerMsg::Exited);
            c.close();
        }
        let _ = fs::remove_file(&self.sock);
        std::process::exit(0)
    }
}

/// Runs in the pane process: takes the terminal, then becomes the login shell.
pub fn pane_helper(shell: &str) -> io::Error {
    if let Err(e) = rustix::process::setsid() {
        return e.into();
    }
    if let Err(e) = rustix::process::ioctl_tiocsctty(io::stdin()) {
        return e.into();
    }
    let name = Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sh");
    Command::new(shell).arg0(format!("-{name}")).exec()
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

pub fn run() -> Result<(), String> {
    let uid = rustix::process::getuid();
    if uid.is_root() {
        return Err("muster does not run as root".into());
    }
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| format!("cannot disable core dumps: {e}"))?;
    let _ = rustix::process::setsid();
    rustix::process::umask(Mode::from_raw_mode(0o077));
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    let dir = prepare_dir(&runtime, uid.as_raw())?;
    let sock = socket_path(&runtime);
    // Held for the server's life, so two starting servers cannot remove each other's socket.
    let lock = File::create(dir.join("lock")).map_err(|e| e.to_string())?;
    if rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
        return Err("a server is already running".into());
    }
    let _ = fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).map_err(|e| format!("{}: {e}", sock.display()))?;
    fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    let sh = Arc::new(Shared {
        inner: Mutex::default(),
        wake: Condvar::new(),
        render_waiting: AtomicBool::new(false),
        connections: AtomicUsize::new(0),
        sock,
        _lock: lock,
    });
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let allowed = rustix::net::sockopt::socket_peercred(&stream)
            .map(|c| peer_allowed(c.uid.as_raw(), uid.as_raw()))
            .unwrap_or(false);
        if !allowed || sh.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            if allowed {
                sh.connections.fetch_sub(1, Ordering::SeqCst);
            }
            continue;
        }
        let sh = sh.clone();
        std::thread::spawn(move || {
            handle(&sh, stream);
            sh.connections.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

fn winsize(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn spawn_pane(sh: &Arc<Shared>, h: &Hello) -> io::Result<PaneRt> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    tcsetwinsize(&master, winsize(h.cols, h.rows))?;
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
    cmd.arg("__pane").arg(&shell);
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if SCRUB_ENV.contains(&k.as_str()) || SCRUB_PREFIX.iter().any(|p| k.starts_with(p)) {
            cmd.env_remove(&k);
        }
    }
    for (k, v) in &h.env {
        if CLIENT_ENV.contains(&k.as_str()) {
            cmd.env(k, v);
        }
    }
    cmd.env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("MUSTER", "1");
    if let Some(home) = std::env::var_os("HOME").filter(|p| Path::new(p).is_dir()) {
        cmd.current_dir(home);
    }
    let mut child = cmd
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave))
        .spawn()?;

    let (input, rx) = sync_channel::<Vec<u8>>(256);
    let mut writer = File::from(master.try_clone()?);
    std::thread::spawn(move || {
        for chunk in rx {
            if writer.write_all(&chunk).is_err() {
                break;
            }
        }
    });

    let mut reader = File::from(master.try_clone()?);
    let replies = input.clone();
    let sh = sh.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 65536];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let reply = {
                let mut g = sh.lock();
                let Some(p) = g.pane.as_mut() else { break };
                let r = catch_unwind(AssertUnwindSafe(|| p.term.feed(&buf[..n])));
                g.dirty = true;
                r
            };
            sh.wake.notify_all();
            match reply {
                Ok(r) if r.is_empty() => {}
                Ok(r) => {
                    let _ = replies.try_send(r);
                }
                Err(_) => {
                    eprintln!("muster: pane parser fault, closing pane");
                    let _ = child.kill();
                    break;
                }
            }
            if sh.render_waiting.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        }
        let _ = child.wait();
        sh.stop()
    });

    let mut term = Pane::new(h.cols, h.rows, SCROLLBACK);
    term.set_kitty(h.kitty);
    Ok(PaneRt {
        term,
        master,
        input,
    })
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
    let my_gen = {
        let mut g = sh.lock();
        if let Some(old) = g.client.take() {
            let _ = old.send(&ServerMsg::Detached("another client attached".into()));
            old.close();
        }
        g.generation += 1;
        g.client = Some(conn.clone());
        match g.pane.as_mut() {
            Some(p) => {
                p.term.resize(hello.cols, hello.rows);
                let _ = tcsetwinsize(&p.master, winsize(hello.cols, hello.rows));
                p.term.set_kitty(hello.kitty);
            }
            None => match spawn_pane(sh, &hello) {
                Ok(p) => g.pane = Some(p),
                Err(e) => {
                    let _ = conn.send(&ServerMsg::Detached(format!("cannot start the shell: {e}")));
                    drop(g);
                    sh.stop()
                }
            },
        }
        if let Some(p) = g.pane.as_mut() {
            let d = Palette::default();
            p.term.palette = Palette {
                fg: hello.fg.unwrap_or(d.fg),
                bg: hello.bg.unwrap_or(d.bg),
            };
        }
        g.dirty = true;
        g.full = true;
        g.generation
    };
    sh.wake.notify_all();
    {
        let (sh, conn) = (sh.clone(), conn.clone());
        std::thread::spawn(move || render(&sh, &conn, my_gen));
    }

    while let Ok(body) = read_body(&mut stream) {
        let Ok(msg) = ClientMsg::decode(&body) else {
            break;
        };
        match msg {
            ClientMsg::Input(b) => {
                let tx = sh.lock().pane.as_ref().map(|p| p.input.clone());
                if let Some(tx) = tx {
                    let _ = tx.send(b);
                }
            }
            ClientMsg::Paste(b) => {
                let job = sh
                    .lock()
                    .pane
                    .as_ref()
                    .map(|p| (p.input.clone(), p.term.paste(&b)));
                if let Some((tx, data)) = job {
                    let _ = tx.send(data);
                }
            }
            ClientMsg::Resize { cols, rows } => {
                let mut g = sh.lock();
                if let Some(p) = g.pane.as_mut() {
                    p.term.resize(cols, rows);
                    let _ = tcsetwinsize(&p.master, winsize(cols, rows));
                }
                g.dirty = true;
                g.full = true;
                drop(g);
                sh.wake.notify_all();
            }
            ClientMsg::Detach => {
                let _ = conn.send(&ServerMsg::Detached("detached".into()));
                break;
            }
            ClientMsg::KillServer => sh.stop(),
            ClientMsg::Hello(_) => break,
        }
    }
    let mut g = sh.lock();
    if g.generation == my_gen {
        g.client = None;
        g.generation += 1;
    }
    drop(g);
    conn.close();
    sh.wake.notify_all();
}

fn next_snapshot(sh: &Shared, my_gen: u64) -> Option<(Snapshot, bool)> {
    sh.render_waiting.store(true, Ordering::Relaxed);
    let mut g = sh.lock();
    sh.render_waiting.store(false, Ordering::Relaxed);
    loop {
        if g.generation != my_gen {
            return None;
        }
        if g.dirty {
            let now = Instant::now();
            let pending = g
                .pane
                .as_ref()
                .and_then(|p| p.term.sync_deadline())
                .map(|d| d.saturating_duration_since(now));
            match pending {
                Some(left) if !left.is_zero() => {
                    g = sh
                        .wake
                        .wait_timeout(g, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                    continue;
                }
                Some(_) => {
                    if let Some(p) = g.pane.as_mut() {
                        let reply = p.term.end_sync();
                        if !reply.is_empty() {
                            let _ = p.input.try_send(reply);
                        }
                    }
                }
                None => {}
            }
            break;
        }
        g = sh.wake.wait(g).unwrap_or_else(|e| e.into_inner());
    }
    g.dirty = false;
    let full = std::mem::take(&mut g.full);
    g.pane.as_ref().map(|p| (p.term.snapshot(), full))
}

fn render(sh: &Shared, conn: &Conn, my_gen: u64) {
    let mut last: Vec<Vec<Cell>> = Vec::new();
    let mut last_meta = None;
    while let Some((snap, full)) = next_snapshot(sh, my_gen) {
        let resized = last.len() != snap.lines.len()
            || last.first().map(Vec::len) != snap.lines.first().map(Vec::len);
        let lines: Vec<(u16, Vec<Cell>)> = snap
            .lines
            .iter()
            .enumerate()
            .filter(|(y, l)| full || resized || last[*y] != **l)
            .map(|(y, l)| (y as u16, l.clone()))
            .collect();
        let meta = (snap.cursor, snap.shape, snap.modes, snap.kitty);
        if lines.is_empty() && last_meta == Some(meta) {
            continue;
        }
        let frame = Frame {
            cols: snap.cols,
            rows: snap.rows,
            lines,
            cursor: snap.cursor,
            shape: snap.shape,
            modes: snap.modes,
            kitty: snap.kitty,
        };
        if conn.send(&ServerMsg::Frame(frame)).is_err() {
            conn.close();
            return;
        }
        last = snap.lines;
        last_meta = Some(meta);
        std::thread::sleep(FRAME_GAP);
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
    fn sr_02_rejects_other_uid() {
        assert!(peer_allowed(1000, 1000));
        assert!(!peer_allowed(1001, 1000));
        assert!(!peer_allowed(0, 1000));
        assert!(!peer_allowed(0, 0));
    }
}
