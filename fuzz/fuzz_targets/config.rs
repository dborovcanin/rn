//! Any config file and size parses or fails cleanly.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let _ = rn::config::parse(text);
    let _ = rn::config::parse_size(text);
});
