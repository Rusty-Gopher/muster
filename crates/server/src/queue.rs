//! Charge each allocation until the PTY writer finishes or discards it.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc::{Receiver, SyncSender, sync_channel},
};

static TOTAL: AtomicUsize = AtomicUsize::new(0);
const PANE: usize = (16 << 20) + 4096;
const SERVER: usize = 64 << 20;

#[derive(Clone)]
pub struct Input {
    tx: SyncSender<Write>,
    used: Arc<AtomicUsize>,
}

pub struct Write {
    pub bytes: Vec<u8>,
    used: Arc<AtomicUsize>,
}

impl Drop for Write {
    fn drop(&mut self) {
        self.used
            .fetch_sub(self.bytes.capacity(), Ordering::Relaxed);
        TOTAL.fetch_sub(self.bytes.capacity(), Ordering::Relaxed);
    }
}

pub fn channel(messages: usize) -> (Input, Receiver<Write>) {
    let (tx, rx) = sync_channel(messages);
    (
        Input {
            tx,
            used: Arc::default(),
        },
        rx,
    )
}

fn reserve(counter: &AtomicUsize, n: usize, limit: usize) -> Result<(), ()> {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
            old.checked_add(n).filter(|v| *v <= limit)
        })
        .map(|_| ())
        .map_err(|_| ())
}

impl Input {
    pub(crate) fn try_send(&self, bytes: Vec<u8>) -> Result<(), ()> {
        let n = bytes.capacity();
        reserve(&self.used, n, PANE)?;
        if reserve(&TOTAL, n, SERVER).is_err() {
            self.used.fetch_sub(n, Ordering::Relaxed);
            return Err(());
        }
        self.tx
            .try_send(Write {
                bytes,
                used: self.used.clone(),
            })
            .map_err(|_| ())
    }
}

#[test]
fn tr_10_stalled_writer_reserves_until_drop_and_failures_refund() {
    let (tx, rx) = channel(1);
    tx.try_send(Vec::with_capacity(PANE)).unwrap();
    let writing = rx.recv().unwrap();
    assert!(tx.clone().try_send(vec![1]).is_err());
    let (other, reader) = channel(1);
    other.try_send(vec![2]).unwrap();
    assert_eq!(reader.recv().unwrap().bytes, [2]);
    drop(writing);
    tx.try_send(vec![3]).unwrap();
    assert!(tx.try_send(vec![4]).is_err());
    assert_eq!(tx.used.load(Ordering::Relaxed), 1);
    drop(rx);
    assert!(tx.try_send(vec![5]).is_err());
    assert_eq!(tx.used.load(Ordering::Relaxed), 0);
}
