//! Splits terminal input into keys for the pane, pastes and muster commands.

use muster_proto::MAX_PASTE;

const PREFIX: u8 = 0x02;
const PREFIX_KITTY: &[u8] = b"\x1b[98;5u";
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Send(Vec<u8>),
    Paste(Vec<u8>),
    Detach,
    PasteTooLarge,
}

#[derive(Default, PartialEq, Eq)]
enum State {
    #[default]
    Normal,
    Prefix,
    Paste,
}

#[derive(Default)]
pub struct Input {
    state: State,
    pending: Vec<u8>,
    paste: Vec<u8>,
    overflow: bool,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Length of the longest tail of `buf` that could be the start of `pat`.
fn partial(buf: &[u8], pat: &[u8]) -> usize {
    (1..pat.len().min(buf.len() + 1))
        .rev()
        .find(|&n| buf.ends_with(&pat[..n]))
        .unwrap_or(0)
}

impl Input {
    /// True when bytes are held back waiting to see whether a marker completes.
    pub fn has_pending(&self) -> bool {
        self.state == State::Normal && !self.pending.is_empty()
    }

    /// Releases held bytes after a pause: they were a key, not a marker.
    pub fn flush(&mut self) -> Vec<Action> {
        if self.has_pending() {
            vec![Action::Send(std::mem::take(&mut self.pending))]
        } else {
            Vec::new()
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<Action> {
        self.pending.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            match self.state {
                State::Normal => {
                    let hits = [
                        find(&self.pending, &[PREFIX]).map(|i| (i, 1, State::Prefix)),
                        find(&self.pending, PREFIX_KITTY)
                            .map(|i| (i, PREFIX_KITTY.len(), State::Prefix)),
                        find(&self.pending, PASTE_START)
                            .map(|i| (i, PASTE_START.len(), State::Paste)),
                    ];
                    match hits.into_iter().flatten().min_by_key(|h| h.0) {
                        Some((i, len, next)) => {
                            if i > 0 {
                                out.push(Action::Send(self.pending[..i].to_vec()));
                            }
                            self.pending.drain(..i + len);
                            self.state = next;
                        }
                        None => {
                            let keep = partial(&self.pending, PASTE_START)
                                .max(partial(&self.pending, PREFIX_KITTY));
                            let cut = self.pending.len() - keep;
                            if cut > 0 {
                                out.push(Action::Send(self.pending.drain(..cut).collect()));
                            }
                            return out;
                        }
                    }
                }
                State::Prefix => {
                    if self.pending.is_empty() {
                        return out;
                    }
                    if self.pending.starts_with(PREFIX_KITTY) {
                        out.push(Action::Send(PREFIX_KITTY.to_vec()));
                        self.pending.drain(..PREFIX_KITTY.len());
                    } else {
                        match self.pending[0] {
                            PREFIX => out.push(Action::Send(vec![PREFIX])),
                            b'q' => out.push(Action::Detach),
                            _ => {}
                        }
                        // An unbound key is dropped; an escape sequence is dropped whole.
                        let n = if self.pending[0] == 0x1b {
                            self.pending.len()
                        } else {
                            1
                        };
                        self.pending.drain(..n);
                    }
                    self.state = State::Normal;
                }
                State::Paste => {
                    let (take, done) = match find(&self.pending, PASTE_END) {
                        Some(i) => (i, true),
                        None => (
                            self.pending.len() - partial(&self.pending, PASTE_END),
                            false,
                        ),
                    };
                    if self.paste.len() + take > MAX_PASTE {
                        self.overflow = true;
                        self.paste.clear();
                    } else if !self.overflow {
                        self.paste.extend_from_slice(&self.pending[..take]);
                    }
                    self.pending.drain(..take);
                    if !done {
                        return out;
                    }
                    self.pending.drain(..PASTE_END.len());
                    let data = std::mem::take(&mut self.paste);
                    out.push(if std::mem::take(&mut self.overflow) {
                        Action::PasteTooLarge
                    } else {
                        Action::Paste(data)
                    });
                    self.state = State::Normal;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> Vec<Action> {
        let mut i = Input::default();
        let mut out: Vec<Action> = chunks.iter().flat_map(|c| i.feed(c)).collect();
        out.extend(i.flush());
        out
    }

    fn sent(a: &[Action]) -> Vec<u8> {
        a.iter()
            .flat_map(|a| {
                if let Action::Send(b) = a {
                    b.clone()
                } else {
                    Vec::new()
                }
            })
            .collect()
    }

    #[test]
    fn tr_07_unbound_keys_pass_unchanged() {
        let keys: &[u8] = b"ls -la\r\x1b[A\x1bOP\x1b[13;2u\x03\x1a\x1b\x7f\xc3\xa9\x1b[<0;10;5M";
        assert_eq!(sent(&run(&[keys])), keys);
        let split: Vec<&[u8]> = keys.chunks(1).collect();
        assert_eq!(sent(&run(&split)), keys);
    }

    #[test]
    fn tr_07_prefix_twice_sends_it_once() {
        assert_eq!(
            run(&[b"a\x02\x02b"]),
            vec![
                Action::Send(b"a".to_vec()),
                Action::Send(vec![2]),
                Action::Send(b"b".to_vec())
            ]
        );
        assert_eq!(run(&[b"\x02", b"\x02"]), vec![Action::Send(vec![2])]);
        assert_eq!(sent(&run(&[b"\x1b[98;5u\x1b[98;5u"])), PREFIX_KITTY);
    }

    #[test]
    fn fr_30_prefix_q_detaches_and_unbound_key_is_dropped() {
        assert_eq!(run(&[b"\x02q"]), vec![Action::Detach]);
        assert_eq!(run(&[b"\x1b[98;5", b"uq"]), vec![Action::Detach]);
        assert_eq!(run(&[b"\x02\x1b[Ax"]), vec![]);
        assert_eq!(run(&[b"\x02yx"]), vec![Action::Send(b"x".to_vec())]);
    }

    #[test]
    fn tr_07_lone_escape_is_released_by_flush() {
        let mut i = Input::default();
        assert_eq!(i.feed(b"\x1b"), vec![]);
        assert!(i.has_pending());
        assert_eq!(i.flush(), vec![Action::Send(vec![0x1b])]);
    }

    #[test]
    fn tr_10_paste_is_collected_across_reads() {
        assert_eq!(
            run(&[b"x\x1b[20", b"0~hello \x02q\x1b[2", b"01~y"]),
            vec![
                Action::Send(b"x".to_vec()),
                Action::Paste(b"hello \x02q".to_vec()),
                Action::Send(b"y".to_vec())
            ]
        );
    }

    #[test]
    fn tr_10_oversized_paste_is_refused() {
        let mut i = Input::default();
        i.feed(PASTE_START);
        let chunk = vec![b'a'; 1 << 20];
        for _ in 0..17 {
            assert_eq!(i.feed(&chunk), vec![]);
        }
        assert_eq!(
            i.feed(b"\x1b[201~ok"),
            vec![Action::PasteTooLarge, Action::Send(b"ok".to_vec())]
        );
        assert_eq!(i.feed(b"k"), vec![Action::Send(b"k".to_vec())]);
    }
}
