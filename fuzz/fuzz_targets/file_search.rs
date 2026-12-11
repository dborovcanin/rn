//! File search never panics, returns at most `limit` paths, each of them a
//! line of the index, and the byte prefilter never changes the results.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rn::files::FileIndex;

fuzz_target!(|data: &[u8]| {
    let Some(split) = data.iter().position(|&b| b == 0) else {
        return;
    };
    let Ok(query) = std::str::from_utf8(&data[..split]) else {
        return;
    };
    let body = &data[split + 1..];
    // A short home, so generated paths often start with it.
    let index = FileIndex::from_bytes(body).with_prefix("/h/");
    let never = || false;
    let limit = 7;
    let fast = index.search_with(query, limit, &never, true).unwrap();
    let slow = index.search_with(query, limit, &never, false).unwrap();
    assert_eq!(fast, slow, "the prefilter changed the results for {query:?}");
    assert!(fast.len() <= limit);
    let text = String::from_utf8_lossy(body);
    for hit in &fast {
        let line = if hit.is_dir { format!("{}/", hit.path) } else { hit.path.clone() };
        assert!(text.split('\n').any(|l| l == line), "{line:?} is not a line of the index");
    }
});
