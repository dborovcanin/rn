//! File search never panics, returns at most `limit` paths, each of them in the
//! index, and neither the byte prefilter nor how paths are written, whole or as
//! names in the folder of the line before, changes the results.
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
    // Names have no `/`, and there are no empty ones.
    let is_line = |line: &&[u8]| !line.is_empty() && (line[0] == b'/' || !line.contains(&b'/'));
    let (mut body, mut whole) = (Vec::new(), Vec::new());
    let mut folder: &[u8] = b"";
    for line in data[split + 1..].split(|&b| b == b'\n').filter(is_line) {
        body.extend([line, b"\n"].concat());
        if let Some(end) = line.iter().rposition(|&b| b == b'/') {
            folder = &line[..=end];
            whole.push(line.to_vec());
        } else {
            whole.push([folder, line].concat());
        }
    }
    let written_out: Vec<u8> = whole.iter().flat_map(|path| [path, &b"\n"[..]].concat()).collect();
    // A short home, so generated paths often start with it.
    let index = |body: &[u8]| FileIndex::from_bytes(body).with_prefix("/h/");
    let (index, written_out) = (index(&body), index(&written_out));
    let never = || false;
    let limit = 7;
    let fast = index.search_with(query, limit, &never, true).unwrap();
    let slow = index.search_with(query, limit, &never, false).unwrap();
    assert_eq!(fast, slow, "the prefilter changed the results for {query:?}");
    let long = written_out.search(query, limit, &never).unwrap();
    assert_eq!(fast, long, "names in their folder are not found as whole paths");
    let count = |index: &FileIndex| index.count(query, &Default::default(), &never);
    assert_eq!(count(&index), count(&written_out));
    assert!(fast.len() <= limit);
    let whole: Vec<_> = whole.iter().map(|path| String::from_utf8_lossy(path)).collect();
    for hit in &fast {
        let line = if hit.is_dir { format!("{}/", hit.path) } else { hit.path.clone() };
        assert!(whole.iter().any(|path| *path == line), "{line:?} is not in the index");
    }
});
