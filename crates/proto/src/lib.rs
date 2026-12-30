//! Messages between the muster client and server.

#![forbid(unsafe_code)]

use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Protocol version; both sides must match (TR-20).
pub const VERSION: u32 = 4;
/// Largest paste the server accepts (TR-10).
pub const MAX_PASTE: usize = 16 << 20;
/// Largest message body either side accepts.
pub const MAX_BODY: usize = 32 << 20;
/// Largest input chunk and largest info text.
pub const MAX_CHUNK: usize = 1 << 20;
/// Largest pane width in cells.
pub const MAX_COLS: u16 = 1000;
/// Largest pane height in cells.
pub const MAX_ROWS: u16 = 500;
/// Largest number of environment entries in a hello.
pub const MAX_ENV: usize = 16;
/// Largest environment value in bytes.
pub const MAX_ENV_LEN: usize = 4096;

/// Cell attribute bits.
pub mod attr {
    pub const BOLD: u16 = 1;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const REVERSE: u16 = 1 << 4;
    pub const HIDDEN: u16 = 1 << 5;
    pub const STRIKE: u16 = 1 << 6;
    pub const WIDE: u16 = 1 << 7;
    pub const SPACER: u16 = 1 << 8;
    pub const ALL: u16 = (1 << 9) - 1;
}

/// Pane mode bits the client mirrors onto the outer terminal.
pub mod mode {
    pub const CURSOR_VISIBLE: u32 = 1;
    pub const APP_CURSOR: u32 = 1 << 1;
    pub const APP_KEYPAD: u32 = 1 << 2;
    pub const MOUSE_CLICK: u32 = 1 << 3;
    pub const MOUSE_DRAG: u32 = 1 << 4;
    pub const MOUSE_MOTION: u32 = 1 << 5;
    pub const MOUSE_SGR: u32 = 1 << 6;
    pub const FOCUS: u32 = 1 << 7;
    pub const ALT_SCREEN: u32 = 1 << 8;
    pub const ALL: u32 = (1 << 9) - 1;
}

/// A 24-bit colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A cell colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(Rgb),
}

/// One screen cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    /// Up to two combining marks; `'\0'` means none.
    pub comb: [char; 2],
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            comb: ['\0'; 2],
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }
}

/// Cursor shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Block,
    Underline,
    Beam,
}

/// A screen update: the listed rows replace the client's copy.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<(u16, Vec<Cell>)>,
    pub cursor: (u16, u16),
    pub shape: Shape,
    pub modes: u32,
    /// Kitty keyboard flags the pane asked for.
    pub kitty: u8,
    /// Ring the outer terminal's bell once.
    pub bell: bool,
}

/// First message from the client.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Hello {
    pub version: u32,
    pub cols: u16,
    pub rows: u16,
    /// The outer terminal supports the kitty keyboard protocol.
    pub kitty: bool,
    pub show_fleet: bool,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    /// Variables new panes take from this client (TR-2).
    pub env: Vec<(String, String)>,
}

/// Client to server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientMsg {
    Hello(Hello),
    /// Raw bytes from the outer terminal: keys, pastes and mouse reports.
    Input(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
    KillServer,
    /// Asks for a text listing of workspaces and tabs.
    List,
    /// Opens the named workspace file; `env` is what its panes take from this client.
    Open {
        name: String,
        env: Vec<(String, String)>,
    },
}

/// Server to client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerMsg {
    Hello {
        version: u32,
    },
    Frame(Frame),
    /// The client was detached; the text says why.
    Detached(String),
    /// The last pane closed and the server is gone.
    Exited,
    /// Answer to `List`.
    Info(String),
}

/// Why a message was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid(pub &'static str);

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid message: {}", self.0)
    }
}

/// A session or workspace-file name: lower-case letters, digits, dash and underscore.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// The control socket of a named session under `$XDG_RUNTIME_DIR` (SR-1, FR-2).
pub fn session_socket(runtime_dir: &Path, session: &str) -> PathBuf {
    runtime_dir.join("muster").join(format!("{session}.sock"))
}

/// The control socket of the default session.
pub fn socket_path(runtime_dir: &Path) -> PathBuf {
    session_socket(runtime_dir, "default")
}

/// Reads one length-prefixed message body.
pub fn read_body(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_BODY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message size out of range",
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(body)
}

fn framed(tag: u8, fill: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut v = vec![0, 0, 0, 0, tag];
    fill(&mut v);
    let len = (v.len() - 4) as u32;
    v[..4].copy_from_slice(&len.to_le_bytes());
    v
}

fn put_bytes(v: &mut Vec<u8>, b: &[u8]) {
    v.extend_from_slice(&(b.len() as u32).to_le_bytes());
    v.extend_from_slice(b);
}

fn put_rgb(v: &mut Vec<u8>, c: Option<Rgb>) {
    match c {
        Some(Rgb(r, g, b)) => v.extend_from_slice(&[1, r, g, b]),
        None => v.push(0),
    }
}

fn put_color(v: &mut Vec<u8>, c: Color) {
    match c {
        Color::Default => v.push(0),
        Color::Indexed(i) => v.extend_from_slice(&[1, i]),
        Color::Rgb(Rgb(r, g, b)) => v.extend_from_slice(&[2, r, g, b]),
    }
}

struct Rd<'a>(&'a [u8]);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Invalid> {
        if self.0.len() < n {
            return Err(Invalid("truncated"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, Invalid> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Invalid> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, Invalid> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn bytes(&mut self) -> Result<&'a [u8], Invalid> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self, max: usize) -> Result<String, Invalid> {
        let b = self.bytes()?;
        if b.len() > max {
            return Err(Invalid("string too long"));
        }
        String::from_utf8(b.to_vec()).map_err(|_| Invalid("not utf-8"))
    }
    fn char(&mut self) -> Result<char, Invalid> {
        char::from_u32(self.u32()?).ok_or(Invalid("bad char"))
    }
    fn rgb(&mut self) -> Result<Option<Rgb>, Invalid> {
        match self.u8()? {
            0 => Ok(None),
            1 => {
                let b = self.take(3)?;
                Ok(Some(Rgb(b[0], b[1], b[2])))
            }
            _ => Err(Invalid("bad colour")),
        }
    }
    fn color(&mut self) -> Result<Color, Invalid> {
        match self.u8()? {
            0 => Ok(Color::Default),
            1 => Ok(Color::Indexed(self.u8()?)),
            2 => {
                let b = self.take(3)?;
                Ok(Color::Rgb(Rgb(b[0], b[1], b[2])))
            }
            _ => Err(Invalid("bad colour")),
        }
    }
    fn size(&mut self) -> Result<(u16, u16), Invalid> {
        let (cols, rows) = (self.u16()?, self.u16()?);
        if cols == 0 || rows == 0 || cols > MAX_COLS || rows > MAX_ROWS {
            return Err(Invalid("size out of range"));
        }
        Ok((cols, rows))
    }
    fn end(&self) -> Result<(), Invalid> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Invalid("trailing bytes"))
        }
    }
}

impl ClientMsg {
    /// Encodes the message with its length prefix.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ClientMsg::Hello(h) => framed(1, |v| {
                v.extend_from_slice(&h.version.to_le_bytes());
                v.extend_from_slice(&h.cols.to_le_bytes());
                v.extend_from_slice(&h.rows.to_le_bytes());
                v.push(h.kitty as u8 | ((h.show_fleet as u8) << 1));
                put_rgb(v, h.fg);
                put_rgb(v, h.bg);
                v.push(h.env.len() as u8);
                for (k, val) in &h.env {
                    put_bytes(v, k.as_bytes());
                    put_bytes(v, val.as_bytes());
                }
            }),
            ClientMsg::Input(b) => framed(2, |v| put_bytes(v, b)),
            ClientMsg::Resize { cols, rows } => framed(4, |v| {
                v.extend_from_slice(&cols.to_le_bytes());
                v.extend_from_slice(&rows.to_le_bytes());
            }),
            ClientMsg::KillServer => framed(6, |_| {}),
            ClientMsg::List => framed(7, |_| {}),
            ClientMsg::Open { name, env } => framed(8, |v| {
                put_bytes(v, name.as_bytes());
                v.push(env.len() as u8);
                for (k, val) in env {
                    put_bytes(v, k.as_bytes());
                    put_bytes(v, val.as_bytes());
                }
            }),
        }
    }

    /// Decodes and validates a message body.
    pub fn decode(body: &[u8]) -> Result<Self, Invalid> {
        let mut r = Rd(body);
        let m = match r.u8()? {
            1 => {
                let version = r.u32()?;
                if version != VERSION {
                    return Ok(ClientMsg::Hello(Hello {
                        version,
                        cols: 80,
                        rows: 24,
                        ..Hello::default()
                    }));
                }
                let (cols, rows) = r.size()?;
                let flags = r.u8()?;
                let kitty = flags & 1 != 0;
                let (fg, bg) = (r.rgb()?, r.rgb()?);
                let n = r.u8()? as usize;
                if n > MAX_ENV {
                    return Err(Invalid("too many variables"));
                }
                let mut env = Vec::with_capacity(n);
                for _ in 0..n {
                    let (k, v) = (r.string(64)?, r.string(MAX_ENV_LEN)?);
                    let name_ok = !k.is_empty()
                        && k.bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
                    if !name_ok || v.contains('\0') {
                        return Err(Invalid("bad variable"));
                    }
                    env.push((k, v));
                }
                ClientMsg::Hello(Hello {
                    version,
                    cols,
                    rows,
                    kitty,
                    show_fleet: flags & 2 != 0,
                    fg,
                    bg,
                    env,
                })
            }
            2 => {
                let b = r.bytes()?;
                if b.len() > MAX_CHUNK {
                    return Err(Invalid("input chunk too large"));
                }
                ClientMsg::Input(b.to_vec())
            }
            4 => {
                let (cols, rows) = r.size()?;
                ClientMsg::Resize { cols, rows }
            }
            6 => ClientMsg::KillServer,
            7 => ClientMsg::List,
            8 => {
                let name = r.string(32)?;
                if !valid_name(&name) {
                    return Err(Invalid("bad name"));
                }
                let n = r.u8()? as usize;
                if n > MAX_ENV {
                    return Err(Invalid("too many variables"));
                }
                let mut env = Vec::with_capacity(n);
                for _ in 0..n {
                    let (k, v) = (r.string(64)?, r.string(MAX_ENV_LEN)?);
                    let name_ok = !k.is_empty()
                        && k.bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
                    if !name_ok || v.contains('\0') {
                        return Err(Invalid("bad variable"));
                    }
                    env.push((k, v));
                }
                ClientMsg::Open { name, env }
            }
            _ => return Err(Invalid("unknown message")),
        };
        r.end()?;
        Ok(m)
    }
}

impl ServerMsg {
    /// Encodes the message with its length prefix.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ServerMsg::Hello { version } => {
                framed(1, |v| v.extend_from_slice(&version.to_le_bytes()))
            }
            ServerMsg::Frame(f) => framed(2, |v| {
                for n in [f.cols, f.rows, f.cursor.0, f.cursor.1, f.lines.len() as u16] {
                    v.extend_from_slice(&n.to_le_bytes());
                }
                v.push(f.shape as u8);
                v.extend_from_slice(&f.modes.to_le_bytes());
                v.push(f.kitty);
                v.push(f.bell as u8);
                for (y, cells) in &f.lines {
                    v.extend_from_slice(&y.to_le_bytes());
                    for c in cells {
                        v.extend_from_slice(&(c.ch as u32).to_le_bytes());
                        let n = c.comb.iter().filter(|&&m| m != '\0').count() as u8;
                        v.push(n);
                        for m in c.comb.iter().filter(|&&m| m != '\0') {
                            v.extend_from_slice(&(*m as u32).to_le_bytes());
                        }
                        put_color(v, c.fg);
                        put_color(v, c.bg);
                        v.extend_from_slice(&c.attrs.to_le_bytes());
                    }
                }
            }),
            ServerMsg::Detached(why) => framed(3, |v| put_bytes(v, why.as_bytes())),
            ServerMsg::Exited => framed(4, |_| {}),
            ServerMsg::Info(text) => framed(5, |v| put_bytes(v, text.as_bytes())),
        }
    }

    /// Decodes and validates a message body.
    pub fn decode(body: &[u8]) -> Result<Self, Invalid> {
        let mut r = Rd(body);
        let m = match r.u8()? {
            1 => ServerMsg::Hello { version: r.u32()? },
            2 => {
                let (cols, rows) = r.size()?;
                let cursor = (r.u16()?, r.u16()?);
                let n = r.u16()?;
                if n > rows || cursor.0 >= cols || cursor.1 >= rows {
                    return Err(Invalid("frame out of range"));
                }
                let shape = match r.u8()? {
                    0 => Shape::Block,
                    1 => Shape::Underline,
                    2 => Shape::Beam,
                    _ => return Err(Invalid("bad cursor shape")),
                };
                let modes = r.u32()?;
                let kitty = r.u8()?;
                let bell = r.u8()?;
                if modes & !mode::ALL != 0 || kitty > 31 || bell > 1 {
                    return Err(Invalid("bad modes"));
                }
                let mut lines = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    let y = r.u16()?;
                    if y >= rows {
                        return Err(Invalid("row out of range"));
                    }
                    let mut cells = Vec::with_capacity(cols as usize);
                    for _ in 0..cols {
                        let ch = r.char()?;
                        let mut comb = ['\0'; 2];
                        let k = r.u8()? as usize;
                        if k > 2 {
                            return Err(Invalid("too many marks"));
                        }
                        for slot in comb.iter_mut().take(k) {
                            *slot = r.char()?;
                            if *slot == '\0' {
                                return Err(Invalid("empty combining mark"));
                            }
                        }
                        let (fg, bg) = (r.color()?, r.color()?);
                        let attrs = r.u16()?;
                        if attrs & !attr::ALL != 0 {
                            return Err(Invalid("bad attributes"));
                        }
                        cells.push(Cell {
                            ch,
                            comb,
                            fg,
                            bg,
                            attrs,
                        });
                    }
                    lines.push((y, cells));
                }
                ServerMsg::Frame(Frame {
                    cols,
                    rows,
                    lines,
                    cursor,
                    shape,
                    modes,
                    kitty,
                    bell: bell == 1,
                })
            }
            3 => ServerMsg::Detached(r.string(256)?),
            4 => ServerMsg::Exited,
            5 => ServerMsg::Info(r.string(MAX_CHUNK)?),
            _ => return Err(Invalid("unknown message")),
        };
        r.end()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(v: &[u8]) -> &[u8] {
        &v[4..]
    }

    #[test]
    fn tr_20_messages_round_trip() {
        let hello = ClientMsg::Hello(Hello {
            version: VERSION,
            cols: 120,
            rows: 40,
            kitty: true,
            show_fleet: true,
            fg: Some(Rgb(1, 2, 3)),
            bg: None,
            env: vec![("SSH_AUTH_SOCK".into(), "/run/x".into())],
        });
        for m in [
            hello,
            ClientMsg::Input(vec![0, 27, 255]),
            ClientMsg::Resize { cols: 80, rows: 24 },
            ClientMsg::KillServer,
            ClientMsg::List,
            ClientMsg::Open {
                name: "api-2".into(),
                env: vec![("DISPLAY".into(), ":0".into())],
            },
        ] {
            assert_eq!(ClientMsg::decode(body(&m.encode())), Ok(m));
        }
        let cell = Cell {
            ch: 'e',
            comb: ['\u{301}', '\0'],
            fg: Color::Indexed(3),
            bg: Color::Rgb(Rgb(9, 8, 7)),
            attrs: attr::BOLD | attr::WIDE,
        };
        let frame = Frame {
            cols: 2,
            rows: 2,
            lines: vec![(1, vec![cell, Cell::default()])],
            cursor: (1, 1),
            shape: Shape::Beam,
            modes: mode::ALT_SCREEN,
            kitty: 5,
            bell: true,
        };
        for m in [
            ServerMsg::Hello { version: 7 },
            ServerMsg::Frame(frame),
            ServerMsg::Detached("bye".into()),
            ServerMsg::Info("ws\n".into()),
            ServerMsg::Exited,
        ] {
            assert_eq!(ServerMsg::decode(body(&m.encode())), Ok(m));
        }
    }

    #[test]
    fn tr_20_other_version_is_reported_not_parsed() {
        let mut v = ClientMsg::Hello(Hello {
            version: VERSION,
            cols: 80,
            rows: 24,
            ..Hello::default()
        })
        .encode();
        v[5] = 99;
        v.truncate(9);
        match ClientMsg::decode(body(&v)) {
            Ok(ClientMsg::Hello(h)) => assert_eq!(h.version, 99),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sr_04_rejects_malformed_client_messages() {
        let bad: &[&[u8]] = &[
            &[],
            &[0],
            &[8],
            &[99, 1, 2],
            &[2, 255, 255, 255, 255],
            &[4, 0, 0, 24, 0],
            &[4, 80, 0, 0, 0],
            &[4, 255, 255, 24, 0],
            &[7, 0],
            &[3, 0, 0, 0, 0],
            &[5],
        ];
        for b in bad {
            assert!(ClientMsg::decode(b).is_err(), "{b:?}");
        }
        let mut env = ClientMsg::Hello(Hello {
            version: VERSION,
            cols: 80,
            rows: 24,
            env: vec![("LD_PRELOAD".into(), "x".into())],
            ..Hello::default()
        })
        .encode();
        assert!(ClientMsg::decode(body(&env)).is_ok());
        let pos = env.windows(10).position(|w| w == b"LD_PRELOAD").unwrap();
        env[pos] = b'l';
        assert_eq!(ClientMsg::decode(body(&env)), Err(Invalid("bad variable")));
    }

    #[test]
    fn rejects_empty_wire_marks_that_would_shift_on_reencoding() {
        let input = [
            2, 1, 0, 5, 0, 0, 0, 0, 0, 2, 0, 0, 32, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0,
            54, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(
            ServerMsg::decode(&input),
            Err(Invalid("empty combining mark"))
        );
    }

    #[test]
    fn sr_07_rejects_malformed_frames() {
        let frame = Frame {
            cols: 1,
            rows: 1,
            lines: vec![(0, vec![Cell::default()])],
            ..Frame::default()
        };
        let good = ServerMsg::Frame(frame).encode();
        assert!(ServerMsg::decode(body(&good)).is_ok());
        for cut in 1..good.len() - 4 {
            assert!(ServerMsg::decode(&good[4..4 + cut]).is_err());
        }
        let mut surrogate = good.clone();
        surrogate[4 + 20..4 + 24].copy_from_slice(&0xD800u32.to_le_bytes());
        assert!(ServerMsg::decode(body(&surrogate)).is_err());
    }

    #[test]
    fn fr_02_fr_20_names_cannot_leave_their_directory() {
        for ok in ["default", "work", "api-2", "a_b", "x"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "../x",
            "a/b",
            "A",
            "a b",
            ".",
            "a.toml",
            "-",
            &"a".repeat(33),
        ] {
            assert_eq!(valid_name(bad), bad == "-", "{bad:?}");
            let mut v = ClientMsg::Open {
                name: "x".into(),
                env: vec![],
            }
            .encode();
            v.splice(9..10, bad.bytes());
            v[5] = bad.len() as u8;
            let len = (v.len() - 4) as u32;
            v[..4].copy_from_slice(&len.to_le_bytes());
            assert_eq!(ClientMsg::decode(&v[4..]).is_ok(), bad == "-", "{bad:?}");
        }
        assert_eq!(
            session_socket(Path::new("/run/u"), "work"),
            PathBuf::from("/run/u/muster/work.sock")
        );
    }

    #[test]
    fn sr_04_read_body_rejects_bad_sizes() {
        assert!(read_body(&mut &[0u8, 0, 0, 0][..]).is_err());
        assert!(read_body(&mut &u32::MAX.to_le_bytes()[..]).is_err());
        assert_eq!(read_body(&mut &[1u8, 0, 0, 0, 5][..]).unwrap(), vec![5]);
    }
}
