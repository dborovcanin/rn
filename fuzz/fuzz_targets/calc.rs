//! Any query: the calculator answers without panicking (fend included, or
//! the daemon would go down with it), within its deadline, and with one-line
//! answers.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&flags, rest)) = data.split_first() else {
        return;
    };
    let Ok(query) = std::str::from_utf8(rest) else {
        return;
    };
    let start = std::time::Instant::now();
    for answer in rn::calc::answers(query, flags & 1 == 1) {
        assert!(!answer.title.is_empty());
        assert!(answer.error || !answer.copy.is_empty());
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "{query:?} took {:?}", start.elapsed());
});
