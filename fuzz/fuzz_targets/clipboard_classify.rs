//! Any copy classifies without panicking, and its preview and excerpt are
//! one line of bounded length; file lists give absolute paths; ages and
//! sizes format for any number.
#![no_main]
use libfuzzer_sys::fuzz_target;

const MIMES: &[&str] = &["text/plain", "text/uri-list", "image/png", "image/jpeg", "UTF8_STRING"];

fuzz_target!(|data: &[u8]| {
    let Some((&pick, bytes)) = data.split_first() else {
        return;
    };
    let mime = MIMES[pick as usize % MIMES.len()];
    if let Some(item) = rn::clipboard::classify(mime, bytes) {
        assert!(!item.preview.contains('\n') && item.preview.len() <= 200);
        assert!(!item.excerpt.contains('\n') && item.excerpt.len() <= 1000);
    }
    let _ = rn::clipboard::hash(mime, bytes);
    for path in rn::clipboard::uri_list_paths(&String::from_utf8_lossy(bytes)) {
        assert!(path.starts_with('/'), "{path} is not absolute");
    }
    let n = bytes.iter().take(8).fold(0i64, |n, b| n << 8 | i64::from(*b));
    let _ = (rn::clipboard::age_short(n), rn::clipboard::age_long(n));
    let _ = rn::clipboard::human_size(n as u64);
});
