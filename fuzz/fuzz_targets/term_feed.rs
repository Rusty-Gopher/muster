#![no_main]
use libfuzzer_sys::fuzz_target;
use muster_term::Pane;

fuzz_target!(|data: &[u8]| {
    let mut pane = Pane::new(80, 24, 100);
    for chunk in data.chunks(97) {
        let reply = pane.feed(chunk);
        assert!(reply.len() <= 8192);
    }
    pane.resize(data.len() as u16 % 300 + 1, data.first().copied().unwrap_or(1) as u16 % 100 + 1);
    pane.end_sync();
    pane.paste(data);
    for line in pane.snapshot().lines {
        for cell in line {
            assert!(!cell.ch.is_control() || cell.ch == '\0');
        }
    }
});
