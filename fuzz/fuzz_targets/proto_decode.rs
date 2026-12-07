#![no_main]
use libfuzzer_sys::fuzz_target;
use muster_proto::{ClientMsg, ServerMsg};

fuzz_target!(|data: &[u8]| {
    if let Ok(m) = ClientMsg::decode(data) {
        assert_eq!(ClientMsg::decode(&m.encode()[4..]).as_ref(), Ok(&m));
    }
    if let Ok(m) = ServerMsg::decode(data) {
        assert_eq!(ServerMsg::decode(&m.encode()[4..]).as_ref(), Ok(&m));
    }
});
