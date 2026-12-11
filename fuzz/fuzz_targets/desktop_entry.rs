//! Any desktop entry parses without panicking, and so does its Exec line.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::path::Path;

fuzz_target!(|text: &str| {
    if let Some(app) = rn::apps::parse(text, Path::new("/a.desktop"), &["sway".into()]) {
        let _ = app.argv();
    }
});
