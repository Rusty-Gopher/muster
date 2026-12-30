//! The muster client: draws frames from the server and forwards keys.

#![forbid(unsafe_code)]

pub mod render;
pub mod view;

use muster_proto::{ClientMsg, Hello, MAX_COLS, MAX_ROWS, Rgb, ServerMsg, VERSION, read_body};
use render::Renderer;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::stdio::{stdin, stdout};
use rustix::termios::{OptionalActions, Termios, isatty, tcgetattr, tcgetwinsize, tcsetattr};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CLIENT_ENV: &[&str] = &["SSH_AUTH_SOCK", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"];
const ENTER: &[u8] = b"\x1b[?1049h\x1b[2J\x1b[H\x1b[?2004h";
const LEAVE: &[u8] = b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?1l\x1b>\x1b[?2004l\x1b[0m\x1b[0 q\x1b[?25h\x1b[?2026l\x1b[?1049l";

static SAVED: Mutex<Option<Termios>> = Mutex::new(None);
static KITTY_PUSHED: AtomicBool = AtomicBool::new(false);
static ENTERED: AtomicBool = AtomicBool::new(false);

fn restore() {
    let saved = SAVED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(t) = saved else { return };
    let mut out = std::io::stdout().lock();
    if KITTY_PUSHED.swap(false, Ordering::SeqCst) {
        let _ = out.write_all(b"\x1b[<u");
    }
    if ENTERED.swap(false, Ordering::SeqCst) {
        let _ = out.write_all(LEAVE);
    }
    let _ = out.flush();
    let _ = tcsetattr(stdin(), OptionalActions::Flush, &t);
}

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Probe {
    kitty: bool,
    fg: Option<Rgb>,
    bg: Option<Rgb>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_rgb(buf: &[u8], prefix: &[u8]) -> Option<Rgb> {
    let rest = &buf[find(buf, prefix)? + prefix.len()..];
    let end = rest.iter().position(|&b| b == 0x07 || b == 0x1b)?;
    let text = std::str::from_utf8(&rest[..end]).ok()?;
    let mut parts = text.split('/').map(|p| {
        let v = u32::from_str_radix(p, 16).ok()?;
        match p.len() {
            1 => Some((v * 17) as u8),
            2 => Some(v as u8),
            3 => Some((v >> 4) as u8),
            4 => Some((v >> 8) as u8),
            _ => None,
        }
    });
    let rgb = Rgb(parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(rgb)
}

fn da_reply_end(buf: &[u8]) -> bool {
    find(buf, b"\x1b[?").is_some_and(|i| {
        buf[i + 3..]
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b';')
            .count()
            + i
            + 3
            < buf.len()
            && buf[i..].contains(&b'c')
    })
}

fn parse_probe(buf: &[u8]) -> Probe {
    let kitty = buf.windows(3).enumerate().any(|(i, w)| {
        w == b"\x1b[?" && {
            let digits = buf[i + 3..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            digits > 0 && buf.get(i + 3 + digits) == Some(&b'u')
        }
    });
    Probe {
        kitty,
        fg: parse_rgb(buf, b"\x1b]10;rgb:"),
        bg: parse_rgb(buf, b"\x1b]11;rgb:"),
    }
}

fn wait_readable(timeout: Duration) -> bool {
    let ts = Timespec {
        tv_sec: timeout.as_secs() as i64,
        tv_nsec: timeout.subsec_nanos() as _,
    };
    let fd = stdin();
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    matches!(poll(&mut fds, Some(&ts)), Ok(n) if n > 0)
}

fn probe() -> Probe {
    let mut out = std::io::stdout().lock();
    if out
        .write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[?u\x1b[c")
        .and_then(|_| out.flush())
        .is_err()
    {
        return Probe::default();
    }
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if !wait_readable(left) {
            break;
        }
        match rustix::io::read(stdin(), &mut chunk) {
            Ok(n) if n > 0 && buf.len() < 4096 => buf.extend_from_slice(&chunk[..n]),
            _ => break,
        }
        if da_reply_end(&buf) {
            break;
        }
    }
    parse_probe(&buf)
}

fn size() -> Option<(u16, u16)> {
    let w = tcgetwinsize(stdout()).ok()?;
    (w.ws_col > 0 && w.ws_row > 0).then_some((w.ws_col.min(MAX_COLS), w.ws_row.min(MAX_ROWS)))
}

fn send(w: &Mutex<UnixStream>, m: &ClientMsg) -> bool {
    w.lock()
        .unwrap_or_else(|e| e.into_inner())
        .write_all(&m.encode())
        .is_ok()
}

fn read_keys(w: &Mutex<UnixStream>) {
    let mut buf = vec![0u8; 65536];
    loop {
        match rustix::io::read(stdin(), &mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if !send(w, &ClientMsg::Input(buf[..n].to_vec())) {
                    return;
                }
            }
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
        }
    }
}

/// The client holds every keystroke and frame, so it leaves no core dump either (SR-6).
fn harden() -> std::io::Result<()> {
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)?;
    Ok(())
}

/// Attaches this terminal to the server. Returns the line to show afterwards.
pub fn attach(mut stream: UnixStream, show_fleet: bool) -> Result<String, String> {
    if !isatty(stdin()) || !isatty(stdout()) {
        return Err("muster needs a terminal".into());
    }
    harden().map_err(|e| format!("cannot make the client non-dumpable: {e}"))?;
    let (cols, rows) = size().ok_or("cannot read the terminal size")?;
    let saved = tcgetattr(stdin()).map_err(|e| e.to_string())?;
    let mut raw = saved.clone();
    raw.make_raw();
    *SAVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(saved);
    let _guard = Guard;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        hook(info);
    }));
    tcsetattr(stdin(), OptionalActions::Flush, &raw).map_err(|e| e.to_string())?;
    let p = probe();

    let env = CLIENT_ENV
        .iter()
        .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
        .collect();
    let hello = Hello {
        version: VERSION,
        cols,
        rows,
        kitty: p.kitty,
        show_fleet,
        fg: p.fg,
        bg: p.bg,
        env,
    };
    stream
        .write_all(&ClientMsg::Hello(hello).encode())
        .map_err(|e| e.to_string())?;
    match read_body(&mut stream)
        .ok()
        .and_then(|b| ServerMsg::decode(&b).ok())
    {
        Some(ServerMsg::Hello { version }) if version == VERSION => {}
        Some(ServerMsg::Hello { version }) => {
            return Err(format!(
                "the running server speaks protocol {version}, this muster speaks {VERSION}. Your panes are still running. Use the old binary to attach, or `muster kill-server` to close them and start fresh."
            ));
        }
        _ => return Err("the server did not answer".into()),
    }

    {
        let mut out = std::io::stdout().lock();
        ENTERED.store(true, Ordering::SeqCst);
        out.write_all(ENTER).map_err(|e| e.to_string())?;
        if p.kitty {
            KITTY_PUSHED.store(true, Ordering::SeqCst);
            out.write_all(b"\x1b[>0u").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
    }

    let writer = Arc::new(Mutex::new(stream.try_clone().map_err(|e| e.to_string())?));
    {
        let w = writer.clone();
        std::thread::spawn(move || read_keys(&w));
    }
    {
        let w = writer.clone();
        std::thread::spawn(move || {
            let mut last = (cols, rows);
            loop {
                std::thread::sleep(Duration::from_millis(100));
                if let Some(now) = size().filter(|s| *s != last) {
                    last = now;
                    if !send(
                        &w,
                        &ClientMsg::Resize {
                            cols: now.0,
                            rows: now.1,
                        },
                    ) {
                        return;
                    }
                }
            }
        });
    }

    let alerts = alerts(
        std::env::var("MUSTER_NOTIFY").as_deref() == Ok("1")
            && std::env::var_os("SSH_CONNECTION").is_none(),
    );
    let mut renderer = Renderer::new(p.kitty);
    let mut buf = Vec::new();
    loop {
        let body =
            read_body(&mut stream).map_err(|_| "lost the connection to the server".to_string())?;
        match ServerMsg::decode(&body).map_err(|e| e.to_string())? {
            ServerMsg::Frame(f) => {
                buf.clear();
                renderer.draw(&f, size().unwrap_or((f.cols, f.rows)), &mut buf);
                if f.bell {
                    buf.push(0x07);
                    if let Some(tx) = &alerts {
                        let _ = tx.try_send(());
                    }
                }
                let mut out = std::io::stdout().lock();
                out.write_all(&buf)
                    .and_then(|_| out.flush())
                    .map_err(|e| e.to_string())?;
            }
            ServerMsg::Detached(why) => return Ok(format!("[{why}]")),
            ServerMsg::Exited => return Ok("[exited]".into()),
            ServerMsg::Hello { .. } | ServerMsg::Info(_) => {}
        }
    }
}

fn alerts(enabled: bool) -> Option<std::sync::mpsc::SyncSender<()>> {
    use std::process::{Command, Stdio};
    if !enabled {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("desktop alerts".into())
        .spawn(move || {
            let mut last = None;
            while rx.recv().is_ok() {
                let now = Instant::now();
                if !alert_due(last, now) {
                    continue;
                }
                last = Some(now);
                let _ = Command::new("/usr/bin/timeout")
                    .args([
                        "-k",
                        "1",
                        "3",
                        "/usr/bin/notify-send",
                        "Muster",
                        "A background pane needs attention",
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        })
        .ok()?;
    Some(tx)
}

fn alert_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(10))
}

#[test]
fn ns_03_disabled_and_duplicate_alerts() {
    assert!(alerts(false).is_none());
    let t = Instant::now();
    assert!(alert_due(None, t));
    assert!(!alert_due(Some(t), t + Duration::from_secs(9)));
    assert!(alert_due(Some(t), t + Duration::from_secs(10)));
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sr_06_the_client_is_not_dumpable() {
        harden().unwrap();
        assert_eq!(
            rustix::process::dumpable_behavior().unwrap(),
            rustix::process::DumpableBehavior::NotDumpable
        );
    }

    #[test]
    fn tr_14_probe_reads_colours_and_kitty() {
        let p = parse_probe(
            b"\x1b]10;rgb:d0d0/cfcf/0000\x1b\\\x1b]11;rgb:1e/2e/3e\x07\x1b[?1u\x1b[?62;4c",
        );
        assert_eq!(
            p,
            Probe {
                kitty: true,
                fg: Some(Rgb(0xd0, 0xcf, 0)),
                bg: Some(Rgb(0x1e, 0x2e, 0x3e))
            }
        );
        assert!(da_reply_end(b"\x1b[?62;4c"));
        assert!(!da_reply_end(b"\x1b[?62;"));
    }

    #[test]
    fn tr_14_probe_ignores_junk() {
        for junk in [
            &b""[..],
            b"\x1b[?62c",
            b"\x1b]10;rgb:zz/00/00\x07",
            b"\x1b]11;rgb:00/00\x07",
            b"\x1b]11;rgb:00/00/00/00\x07",
            b"\x1b]11;rgb:00000/0/0\x07",
            b"\x1b[?u",
        ] {
            assert_eq!(parse_probe(junk), Probe::default(), "{junk:?}");
        }
    }
}
