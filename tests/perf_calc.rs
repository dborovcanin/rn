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
fn a_runaway_query_does_not_hold_the_window() {
    let start = Instant::now();
    assert!(rn::calc::answers("2^100000000", false).is_empty());
    let took = start.elapsed();
    eprintln!("perf calc runaway: {took:?} (budget {BUDGET_RUNAWAY_MS} ms)");
    assert!(took <= Duration::from_secs_f64(BUDGET_RUNAWAY_MS / 1000.0));
}
