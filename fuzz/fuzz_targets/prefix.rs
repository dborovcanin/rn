//! A prefix is only ever recognised at the start, and what is left is the
//! rest of the query.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|query: &str| {
    let prefixes = rn::views::Prefixes::default();
    if let Some((view, rest)) = prefixes.split(query) {
        let prefix = prefixes.typed(view).expect("a view with a prefix");
        assert!(query.starts_with(&prefix));
        assert!(query.ends_with(rest));
    }
});
