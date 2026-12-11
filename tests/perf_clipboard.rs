//! Clipboard history speed with a full history (the default 2000 entries).
//! Release build only: `make perf`. Budgets are about three times what was
//! measured when set; raise one only with a reason in the commit.

use rn::clipboard::{Limits, Store};
use rn::rank::Ranker;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ENTRIES: usize = 2000;
/// One copy recorded: open the store, insert, evict. `rn clip-store` does
/// this on every copy. Measured 0.6 ms.
const BUDGET_INSERT_MS: f64 = 2.0;
/// Reading the whole history, as the view does when shown. Measured 1.2 ms.
const BUDGET_LIST_MS: f64 = 4.0;
/// Ranking the whole history for one key press. Measured 0.16 ms.
const BUDGET_RANK_MS: f64 = 0.5;

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rn-perf-clip-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn text(i: usize) -> String {
    const WORDS: &[&str] = &[
        "cargo",
        "build",
        "release",
        "https://example.org/page",
        "fn main",
        "let x = 1;",
        "meeting notes",
        "password reset",
        "ssh user@host",
        "SELECT * FROM t",
    ];
    format!(
        "{} {} {i}",
        WORDS[i % WORDS.len()],
        WORDS[(i * 7) % WORDS.len()]
    )
}

/// A history of `ENTRIES` texts.
fn full(dir: &std::path::Path) -> Store {
    let mut store = Store::open(dir).unwrap();
    let limits = Limits {
        max_entries: ENTRIES,
        max_total: 200 << 20,
    };
    for i in 0..ENTRIES {
        store
            .insert("text/plain", text(i).as_bytes(), i as i64, limits)
            .unwrap();
    }
    store
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn recording_a_copy_is_fast_with_a_full_history() {
    let dir = dir("insert");
    drop(full(&dir));
    let limits = Limits {
        max_entries: ENTRIES,
        max_total: 200 << 20,
    };
    let times: Vec<Duration> = (0..200)
        .map(|i| {
            let start = Instant::now();
            let mut store = Store::open(&dir).unwrap();
            store
                .insert(
                    "text/plain",
                    format!("new copy {i}").as_bytes(),
                    1_000_000 + i,
                    limits,
                )
                .unwrap();
            start.elapsed()
        })
        .collect();
    let median = median(times);
    eprintln!("perf clipboard insert: median {median:?} (budget {BUDGET_INSERT_MS} ms)");
    assert!(ms(median) <= BUDGET_INSERT_MS);
    assert_eq!(
        Store::open(&dir).unwrap().list().unwrap().len(),
        ENTRIES,
        "evicted to the limit"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn listing_and_searching_a_full_history_is_fast() {
    let dir = dir("list");
    let store = full(&dir);
    let list: Vec<Duration> = (0..20)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(store.list().unwrap());
            start.elapsed()
        })
        .collect();
    let entries = store.list().unwrap();
    let mut ranker = Ranker::default();
    let mut rank = Vec::new();
    for _ in 0..10 {
        for query in [
            "c", "ca", "car", "carg", "cargo", "https", "zzqx", "meet no",
        ] {
            let start = Instant::now();
            std::hint::black_box(ranker.rank_by(&entries, query, 200, |_| 0.1));
            rank.push(start.elapsed());
        }
    }
    let (list, rank) = (median(list), median(rank));
    eprintln!(
        "perf clipboard {ENTRIES}: list {list:?} (budget {BUDGET_LIST_MS} ms), \
         rank {rank:?} (budget {BUDGET_RANK_MS} ms)"
    );
    assert!(ms(list) <= BUDGET_LIST_MS);
    assert!(ms(rank) <= BUDGET_RANK_MS);
    std::fs::remove_dir_all(dir).unwrap();
}
