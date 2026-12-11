//! Ranking speed per keystroke. Timings mean something only in a release
//! build, so these run with `make perf` and are skipped by a debug
//! `cargo test`.
//!
//! Budgets are about three times what was measured when they were set
//! (Ryzen laptop, 2026-12): tight enough to catch a regression, loose
//! enough not to flake. Raise one only with a reason in the commit.

use rn::rank::{Item, Ranker};
use std::hint::black_box;
use std::time::{Duration, Instant};

/// What typing "firefox" sends, one query per key, plus queries that find
/// nothing, find almost everything, and use two words.
const TYPING: &[&str] = &[
    "f", "fi", "fir", "fire", "firef", "firefo", "firefox", "zzqx", "e", "web brow",
];

struct Entry {
    name: String,
    haystack: String,
}

impl Item for Entry {
    fn name(&self) -> &str {
        &self.name
    }
    fn haystack(&self) -> &str {
        &self.haystack
    }
}

/// `n` entries shaped like desktop entries, the same every run.
fn synthetic(n: usize) -> Vec<Entry> {
    const WORDS: &[&str] = &[
        "fire", "fox", "office", "writer", "calc", "term", "foot", "code", "edit", "media",
        "player", "files", "manager", "web", "browser", "settings", "system", "monitor", "image",
        "viewer", "mail", "chat", "music", "video", "audio", "network", "print", "scan", "disk",
        "font", "color", "picker", "notes", "draw", "paint", "game", "clock", "weather", "maps",
    ];
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        WORDS[(seed % WORDS.len() as u64) as usize]
    };
    (0..n)
        .map(|i| {
            let name = format!("{} {} {i}", next(), next());
            let haystack = format!("{name} {} {} {} {}", next(), next(), next(), next());
            Entry { name, haystack }
        })
        .collect()
}

/// The median and slowest time of `rank` over every query in `TYPING`.
fn time_typing<T: Item>(items: &[T], rounds: usize) -> (Duration, Duration) {
    let mut ranker = Ranker::default();
    let mut times = Vec::with_capacity(rounds * TYPING.len());
    for _ in 0..rounds {
        for query in TYPING {
            let start = Instant::now();
            black_box(ranker.rank(black_box(items), query, 50));
            times.push(start.elapsed());
        }
    }
    times.sort();
    (times[times.len() / 2], times[times.len() - 1])
}

fn check(label: &str, items: usize, (median, max): (Duration, Duration), budget: Duration) {
    eprintln!("perf {label}: {items} items, median {median:?}, max {max:?} (budget {budget:?})");
    assert!(
        median <= budget,
        "{label}: median {median:?} per keystroke is over the {budget:?} budget"
    );
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn installed_apps_rank_well_within_a_frame() {
    let apps = rn::apps::load();
    check(
        "rank installed apps",
        apps.len(),
        time_typing(&apps, 50),
        Duration::from_micros(BUDGET_INSTALLED_US),
    );
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn twenty_thousand_items_rank_within_a_frame() {
    let items = synthetic(20_000);
    check(
        "rank 20k items",
        items.len(),
        time_typing(&items, 10),
        Duration::from_micros(BUDGET_20K_US),
    );
}

/// Median per keystroke over the installed desktop entries (133 when set):
/// measured 21 µs.
const BUDGET_INSTALLED_US: u64 = 100;
/// Median per keystroke over 20 000 entries: measured 2.2 ms.
const BUDGET_20K_US: u64 = 7_000;
