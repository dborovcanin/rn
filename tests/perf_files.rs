//! File index speed: building it, and searching it per keystroke. Release
//! build only: `make perf`. Budgets are about three times what was measured
//! when they were set (16 threads, NVMe, 2026-12).
//!
//! `RN_INDEX=/path/to/files.idx make perf` also times a real index.

use rn::files::{CANDIDATES_PER_RESULT, FileIndex};
use std::time::{Duration, Instant};

/// Typing "report" and "main rs", one query per key, plus a miss.
const TYPING: &[&str] = &[
    "r", "re", "rep", "repo", "repor", "report", "m", "ma", "mai", "main", "main r", "main rs",
    "zzqxj",
];

/// Median per keystroke over 1 000 000 synthetic paths (about 70 MB):
/// measured 10 ms. (A real home of 760 000 paths, 74 MB: 8 ms.)
const BUDGET_SEARCH_1M_MS: u64 = 30;
/// Memory that searching those takes, of an index of 70 MB.
const BUDGET_SEARCH_MB: u64 = 16;
/// Building an index of 50 000 files in a temporary tree, warm cache:
/// measured 9 ms.
const BUDGET_BUILD_50K_MS: u64 = 100;

fn synthetic_index(n: usize) -> Vec<u8> {
    const DIRS: &[&str] = &[
        "Documents",
        "Projects",
        "src",
        "go",
        "pkg",
        "mod",
        "github.com",
        "notes",
        "photos",
        "2025",
        "2026",
        "work",
        "rn",
        "slate",
        "assets",
        "tests",
        "lib",
        "internal",
        "docs",
    ];
    const NAMES: &[&str] = &[
        "main", "lib", "mod", "index", "readme", "notes", "config", "util", "handler", "server",
        "client", "test", "image", "photo", "invoice", "plan", "design", "draft", "summary",
    ];
    const EXTS: &[&str] = &[
        "rs", "go", "md", "txt", "toml", "json", "png", "jpg", "pdf", "js",
    ];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut out = Vec::with_capacity(n * 70);
    for i in 0..n {
        out.extend_from_slice(b"/home/user");
        for _ in 0..2 + next(5) {
            out.push(b'/');
            out.extend_from_slice(DIRS[next(DIRS.len())].as_bytes());
        }
        let line = format!(
            "/{}_{i}.{}\n",
            NAMES[next(NAMES.len())],
            EXTS[next(EXTS.len())]
        );
        out.extend_from_slice(line.as_bytes());
    }
    out
}

fn time_typing(index: &FileIndex, rounds: usize) -> (Duration, Duration) {
    let mut times = Vec::new();
    for _ in 0..rounds {
        for query in TYPING {
            let start = Instant::now();
            let hits = index.search(query, 200, &|| false).unwrap();
            times.push(start.elapsed());
            std::hint::black_box(hits);
        }
    }
    times.sort();
    (times[times.len() / 2], times[times.len() - 1])
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn searching_a_million_paths_fits_a_keystroke() {
    let index = million_paths("search");
    let (median, max) = time_typing(&index, 3);
    eprintln!(
        "perf files search 1M: median {median:?}, max {max:?} (budget {BUDGET_SEARCH_1M_MS} ms)"
    );
    assert!(median <= Duration::from_millis(BUDGET_SEARCH_1M_MS));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn searching_a_million_paths_takes_little_memory() {
    // As many as root and the files view ask for.
    for limit in [100, 1000].map(|shown| shown * CANDIDATES_PER_RESULT) {
        // Opened again: what a search leaves behind would hide what it took.
        let index = million_paths("memory");
        // Has the kernel forget the most there was so far.
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = resident_mb("VmRSS:");
        for query in TYPING {
            std::hint::black_box(index.search(query, limit, &|| false));
        }
        let more = resident_mb("VmHWM:").saturating_sub(before);
        eprintln!(
            "perf files memory 1M: {more} MB more for {limit} (budget {BUDGET_SEARCH_MB} MB)"
        );
        assert!(more <= BUDGET_SEARCH_MB);
    }
}

/// An index in a file, as the daemon has it.
fn million_paths(name: &str) -> FileIndex {
    let file = std::env::temp_dir().join(format!("rn-perf-{name}-{}.idx", std::process::id()));
    std::fs::write(&file, synthetic_index(1_000_000)).unwrap();
    let index = FileIndex::open(&file);
    std::fs::remove_file(&file).unwrap();
    index
}

/// All that counts as this process's memory, files it has mapped too: as it is
/// now, or the most it was.
fn resident_mb(name: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix(name));
    let kb = line.unwrap().trim().trim_end_matches(" kB");
    kb.parse::<u64>().unwrap() / 1024
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn real_index_search_when_given() {
    let Ok(path) = std::env::var("RN_INDEX") else {
        return;
    };
    let index = FileIndex::open(path.as_ref());
    for query in TYPING {
        let mut times: Vec<Duration> = (0..3)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(index.search(query, 200, &|| false));
                start.elapsed()
            })
            .collect();
        times.sort();
        let start = Instant::now();
        let count = index.count(query, &Default::default(), &|| false).unwrap();
        eprintln!(
            "  {query:>8}: {:?}, all {count} counted in {:?}",
            times[1],
            start.elapsed()
        );
    }
    let (median, max) = time_typing(&index, 3);
    eprintln!(
        "perf files search {path} ({} paths): median {median:?}, max {max:?}",
        index.len()
    );
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn building_an_index_is_quick() {
    let root = std::env::temp_dir().join(format!("rn-perf-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for d in 0..500 {
        let dir = root.join(format!("dir{}/sub{}", d / 25, d));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            std::fs::write(dir.join(format!("file{f}.txt")), "").unwrap();
        }
    }
    let config = rn::config::Files {
        dirs: vec![root.to_string_lossy().into_owned()],
        exclude: Vec::new(),
        ..rn::config::Files::default()
    };
    let out = root.with_extension("idx");
    let start = Instant::now();
    let count = rn::index::build(&config, &out).unwrap();
    let took = start.elapsed();
    eprintln!("perf index build: {count} paths in {took:?} (budget {BUDGET_BUILD_50K_MS} ms)");
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_file(&out).unwrap();
    assert!(count >= 50_000);
    assert!(took <= Duration::from_millis(BUDGET_BUILD_50K_MS));
}
