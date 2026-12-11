//! A prefix is only ever recognised at the start, and what is left is the
//! rest of the query.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|query: &str| {
    if let Some((view, rest)) = rn::views::split_prefix(query) {
        let prefix = rn::views::VIEWS[view].prefix.expect("a view with a prefix");
        assert!(query.starts_with(&format!("{prefix}:")));
        assert!(query.ends_with(rest));
    }
});
