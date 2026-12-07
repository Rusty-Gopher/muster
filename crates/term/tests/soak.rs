//! A long random run against the parser and the message decoders (SR-14).
//! `MUSTER_SOAK_SECONDS=600 cargo test --release -p muster-term --test soak -- --ignored --nocapture`

use muster_proto::{ClientMsg, ServerMsg};
use muster_term::Pane;
use std::time::{Duration, Instant};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const PIECES: &[&[u8]] = &[
    b"\x1b[",
    b"\x1b]",
    b"\x1bP",
    b"\x1b_",
    b"\x1b^",
    b"\x1bX",
    b"\x1b\\",
    b"\x07",
    b"\x18",
    b"\x1b",
    b";",
    b":",
    b"?",
    b">",
    b"=",
    b"$",
    b" ",
    b"h",
    b"l",
    b"m",
    b"H",
    b"J",
    b"K",
    b"r",
    b"t",
    b"u",
    b"q",
    b"n",
    b"c",
    b"S",
    b"T",
    b"L",
    b"M",
    b"@",
    b"P",
    b"X",
    b"0",
    b"1",
    b"9",
    b"65535",
    b"99999999999",
    b"2026",
    b"1049",
    b"2004",
    b"1000",
    b"1006",
    b"1003",
    b"6",
    b"25",
    b"7",
    b"38;2;1;2;3",
    b"48;5;200",
    b"4:3",
    b"\x1b[?2026h",
    b"\x1b[?2026l",
    b"\x1b[?1049h",
    b"\x1b[?1049l",
    b"\x1b[>5u",
    b"\x1b[<u",
    b"\x1b[?u",
    b"\x1b[6n",
    b"\x1b[c",
    b"\x1b[>c",
    b"\x1b[21t",
    b"\x1b[18t",
    b"\x1b[22;0t",
    b"\x1b[23;0t",
    b"\x1b[!p",
    b"\x1bc",
    b"\x1b7",
    b"\x1b8",
    b"\x1bM",
    b"\x1bD",
    b"\x1bE",
    b"\x1b(0",
    b"\x1b#8",
    b"\x1b]0;title\x07",
    b"\x1b]2;",
    b"\x1b]52;c;aGk=\x07",
    b"\x1b]52;c;?\x07",
    b"\x1b]8;;https://a.b/c\x07",
    b"\x1b]8;;\x07",
    b"\x1b]10;?\x07",
    b"\x1b]11;?\x07",
    b"\x1b]4;1;?\x07",
    b"\x1b]104\x07",
    b"\x1b]7717;state=blocked\x07",
    b"\x1b]7717;state=",
    b"\x1bP$q\"p\x1b\\",
    b"\x1bP+q544e\x1b\\",
    b"\r",
    b"\n",
    b"\t",
    b"\x08",
    b"\x0e",
    b"\x0f",
    b"\x00",
    b"\x7f",
    b"plain text ",
    "\u{65e5}\u{672c}\u{8a9e}".as_bytes(),
    "e\u{301}\u{301}\u{301}".as_bytes(),
    "\u{1f44d}\u{1f3fd}".as_bytes(),
    "\u{200d}".as_bytes(),
    "\u{9b}".as_bytes(),
    b"\xff\xfe",
    b"\xc2",
    b"\xe2\x82",
    b"\xf0\x9f",
];

fn seconds() -> u64 {
    std::env::var("MUSTER_SOAK_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
}

#[test]
#[ignore]
fn sr_14_parser_soak() {
    let end = Instant::now() + Duration::from_secs(seconds());
    let mut rng = Rng(0x243f6a8885a308d3);
    let (mut rounds, mut bytes) = (0u64, 0u64);
    while Instant::now() < end {
        let mut pane = Pane::new(
            1 + rng.below(200) as u16,
            1 + rng.below(60) as u16,
            rng.below(300),
        );
        pane.set_kitty(rng.below(2) == 0);
        for _ in 0..200 {
            let mut input = Vec::new();
            for _ in 0..1 + rng.below(40) {
                match rng.below(10) {
                    0 => input.extend_from_slice(&rng.next().to_le_bytes()),
                    1 => input.extend(
                        std::iter::repeat_n(PIECES[rng.below(PIECES.len())], 1 + rng.below(300))
                            .flatten(),
                    ),
                    _ => input.extend_from_slice(PIECES[rng.below(PIECES.len())]),
                }
            }
            if rng.below(4) == 0 && !input.is_empty() {
                let at = rng.below(input.len());
                input[at] ^= 1 << rng.below(8);
            }
            bytes += input.len() as u64;
            let mut rest = input.as_slice();
            while !rest.is_empty() {
                let n = (1 + rng.below(64)).min(rest.len());
                let reply = pane.feed(&rest[..n]);
                assert!(reply.len() <= 8192, "reply of {} bytes", reply.len());
                assert!(
                    !reply.windows(5).any(|w| w == b"title" || w == b"plain"),
                    "pane text came back: {reply:?}"
                );
                rest = &rest[n..];
            }
            match rng.below(12) {
                0 => pane.resize(1 + rng.below(300) as u16, 1 + rng.below(100) as u16),
                1 => drop(pane.end_sync()),
                2 => pane.scroll(rng.below(400) as i32 - 200),
                3 => drop(pane.paste(&input)),
                4 => drop(pane.link_at(rng.below(80) as i32 - 40, rng.below(250))),
                5 => drop(pane.line_text(rng.below(400) as i32 - 350)),
                _ => {}
            }
            let snap = pane.snapshot();
            assert_eq!(snap.lines.len(), snap.rows as usize);
            assert!(snap.cursor.0 < snap.cols && snap.cursor.1 < snap.rows);
            for cell in snap.lines.iter().flatten() {
                assert!(!cell.ch.is_control(), "{:?} in a cell", cell.ch);
            }
            if let Some(t) = pane.notes.title.take() {
                assert!(t.chars().count() <= 64 && !t.chars().any(char::is_control));
            }
            if let Some(c) = pane.notes.copy.take() {
                assert!(c.len() <= 100_000);
            }
            assert!(pane.history() <= 300);
        }
        rounds += 1;
    }
    eprintln!(
        "parser soak: {rounds} panes, {} MB of input, no fault",
        bytes >> 20
    );
}

#[test]
#[ignore]
fn sr_14_decoder_soak() {
    let end = Instant::now() + Duration::from_secs(seconds());
    let mut rng = Rng(0x13198a2e03707344);
    let seeds: Vec<Vec<u8>> = vec![
        ClientMsg::Input(b"abc".to_vec()).encode(),
        ClientMsg::Resize { cols: 80, rows: 24 }.encode(),
        ClientMsg::Open {
            name: "api".into(),
            env: vec![("DISPLAY".into(), ":0".into())],
        }
        .encode(),
        ClientMsg::Hello(muster_proto::Hello {
            version: muster_proto::VERSION,
            cols: 80,
            rows: 24,
            env: vec![("DISPLAY".into(), ":0".into())],
            ..Default::default()
        })
        .encode(),
        ServerMsg::Detached("bye".into()).encode(),
        ServerMsg::Frame(muster_proto::Frame {
            cols: 3,
            rows: 2,
            lines: vec![
                (0, vec![muster_proto::Cell::default(); 3]),
                (1, vec![muster_proto::Cell::default(); 3]),
            ],
            ..Default::default()
        })
        .encode(),
    ];
    let mut rounds = 0u64;
    while Instant::now() < end {
        for _ in 0..10_000 {
            let mut body = seeds[rng.below(seeds.len())][4..].to_vec();
            for _ in 0..rng.below(4) {
                match rng.below(4) {
                    0 if !body.is_empty() => {
                        let at = rng.below(body.len());
                        body[at] = rng.next() as u8;
                    }
                    1 => body.truncate(rng.below(body.len() + 1)),
                    2 => body.extend_from_slice(&rng.next().to_le_bytes()[..rng.below(8)]),
                    _ => body.insert(rng.below(body.len() + 1), rng.next() as u8),
                }
            }
            if let Ok(m) = ClientMsg::decode(&body) {
                assert_eq!(ClientMsg::decode(&m.encode()[4..]).as_ref(), Ok(&m));
            }
            if let Ok(m) = ServerMsg::decode(&body) {
                assert_eq!(ServerMsg::decode(&m.encode()[4..]).as_ref(), Ok(&m));
            }
            rounds += 1;
        }
    }
    eprintln!("decoder soak: {rounds} messages, no fault");
}
