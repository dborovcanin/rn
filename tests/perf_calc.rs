//! Calculator speed per key press, in root where every key with a digit is
//! tried. Release build only: `make perf`. Budgets are about three times
//! what was measured when set; raise one only with a reason in the commit.

use std::time::{Duration, Instant};

/// What typing two conversions and a sum sends, one query per key.
const TYPING: &[&str] = &[
    "5",
    "5 ",
    "5 f",
    "5 ft",
    "5 ft ",
    "5 ft t",
    "5 ft to",
    "5 ft to ",
    "5 ft to c",
    "5 ft to cm",
    "12",
    "12*",
    "12*7",
    "25c",
    "25c to f",
    "1 GiB to MB",
];
/// Median per key: most keys are not calculations and skip fend. Measured
/// 2 µs.
const BUDGET_KEY_MS: f64 = 0.01;
/// The slowest key, fend on its own thread. Measured 0.32 ms.
const BUDGET_MAX_MS: f64 = 1.0;
/// The slowest key of a time conversion in root, a lookup of two cities, with
/// the zone names loaded. Measured 0.1 ms. Loading them, on the first city and
/// then at most every five minutes, takes 3 ms, more from a cold disk; printed
/// only.
const BUDGET_TIME_MAX_MS: f64 = 0.5;
/// A runaway query is given up on after 100 ms plus 20 ms of grace.
const BUDGET_RUNAWAY_MS: f64 = 150.0;

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn typing_a_calculation_fits_a_keystroke() {
    let mut times = Vec::new();
    for _ in 0..20 {
        for query in TYPING {
            let start = Instant::now();
            std::hint::black_box(rn::calc::answers(query, false));
            times.push(start.elapsed());
        }
    }
    times.sort();
    let (median, max) = (times[times.len() / 2], times[times.len() - 1]);
    eprintln!(
        "perf calc key: median {median:?}, max {max:?} (budgets {BUDGET_KEY_MS} ms, {BUDGET_MAX_MS} ms)"
    );
    assert!(median <= Duration::from_secs_f64(BUDGET_KEY_MS / 1000.0));
    assert!(max <= Duration::from_secs_f64(BUDGET_MAX_MS / 1000.0));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn typing_a_time_conversion_fits_a_keystroke() {
    let now = chrono::Local::now();
    let start = Instant::now();
    assert!(rn::calendar::conversion("now in Tokyo", now, "").is_some());
    let first = start.elapsed();
    let mut times = Vec::new();
    for _ in 0..20 {
        for query in [
            "15:00 Istanbul to Buenos Aires",
            "now in Tokyo",
            "4:30PM belgrade to fort worth",
            "5 ft to cm",
        ] {
            for end in 1..=query.len() {
                let start = Instant::now();
                std::hint::black_box(rn::calendar::conversion(&query[..end], now, ""));
                times.push(start.elapsed());
            }
        }
    }
    times.sort();
    let (median, max) = (times[times.len() / 2], times[times.len() - 1]);
    eprintln!(
        "perf time conversion key: first {first:?}, median {median:?}, max {max:?} (budget {BUDGET_TIME_MAX_MS} ms)"
    );
    assert!(max <= Duration::from_secs_f64(BUDGET_TIME_MAX_MS / 1000.0));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn a_runaway_query_does_not_hold_the_window() {
    let start = Instant::now();
    assert!(rn::calc::answers("2^100000000", false).is_empty());
    let took = start.elapsed();
    eprintln!("perf calc runaway: {took:?} (budget {BUDGET_RUNAWAY_MS} ms)");
    assert!(took <= Duration::from_secs_f64(BUDGET_RUNAWAY_MS / 1000.0));
}

/// A calculation asked for by another program, after years of use: measured
/// 0.07 ms, and 14 ms when it read all of that first.
const BUDGET_QUERY_MS: f64 = 2.0;

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn a_calculation_does_not_read_the_usage_history() {
    let dir = std::env::temp_dir().join(format!("rn-perf-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    drop(rn::frecency::Frecency::open(&dir));
    let store = rusqlite::Connection::open(dir.join("frecency.db")).unwrap();
    let fill = "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 50000)
                INSERT INTO uses SELECT 'file:/home/user/' || i, 1, i FROM n";
    store.execute(fill, []).unwrap();
    drop(store);
    let config = rn::config::Config::default();
    let mut times: Vec<f64> = (0..21)
        .map(|_| {
            let start = Instant::now();
            let found = rn::query::search(&config, &dir, "calc", "2+2", 1).unwrap();
            assert_eq!(found[0].value, "4");
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    eprintln!("perf calc query: median {median:.2} ms (budget {BUDGET_QUERY_MS} ms)");
    assert!(median <= BUDGET_QUERY_MS);
}
