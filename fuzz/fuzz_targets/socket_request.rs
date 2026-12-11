//! Whatever arrives on the socket parses or fails cleanly.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|line: &str| {
    let _ = serde_json::from_str::<rn::ipc::Request>(line);
});
