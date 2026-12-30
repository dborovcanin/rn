//! The planner's speed with a thousand items, a tenth of them repeating.
//! Release build only: `make perf`. Budgets are about three times what was
//! measured when set; raise one only with a reason in the commit.

use chrono::{Days, Local, TimeZone};
use rn::calendar::GRID_DAYS;
use rn::planner::{Planner, agenda, parse};
use rn::rank::Ranker;
use std::hint::black_box;
use std::time::{Duration, Instant};

const ITEMS: usize = 1000;
/// Reading what is typed, the slowest key. Measured 3.5 µs.
const BUDGET_PARSE_MS: f64 = 0.02;
/// Finding a month's days with items, and those of one day. Measured 12 µs.
const BUDGET_MONTH_MS: f64 = 0.05;
/// Finding when the next reminder is due, after every change. Measured
/// 0.45 ms.
const BUDGET_DUE_MS: f64 = 1.5;
/// Listing what `rem:` does, for one key. Measured 0.3 ms.
const BUDGET_AGENDA_MS: f64 = 1.0;

/// Finding how each part of 10,000 characters of details looks, for one key.
const BUDGET_LOOKS_MS: f64 = 1.0;

const TYPING: &[&str] = &[
    "tomorrow 9am call Ana about the contract",
    "every mon, wed and friday 10am team standup in the small room",
    "send the invoice to the accountant on 31. December 2026. at 20:00",
    "in 20 minutes check the oven",
];

/// The median and the slowest of `times`, checked against `budget` in ms.
fn check(name: &str, budget: f64, slowest: bool, mut times: Vec<Duration>) {
    times.sort();
    let (median, max) = (times[times.len() / 2], times[times.len() - 1]);
    eprintln!("perf planner {name}: median {median:?}, max {max:?} (budget {budget} ms)");
    let checked = if slowest { max } else { median };
    assert!(checked <= Duration::from_secs_f64(budget / 1000.0));
}

fn time<T>(times: &mut Vec<Duration>, run: impl FnOnce() -> T) {
    let start = Instant::now();
    black_box(run());
    times.push(start.elapsed());
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn reading_an_item_fits_a_keystroke() {
    let now = Local.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
    let read = |text: &str| parse(text, now.date_naive(), now, "%d. %B %Y.");
    let mut times = Vec::new();
    for text in TYPING {
        for end in 1..=text.len() {
            // The best of a few: one that was interrupted says nothing.
            let mut tries = Vec::new();
            (0..5).for_each(|_| time(&mut tries, || read(&text[..end])));
            times.push(tries.into_iter().min().unwrap());
        }
    }
    check("key", BUDGET_PARSE_MS, true, times);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn a_full_planner_is_listed_at_once() {
    let dir = std::env::temp_dir().join(format!("rn-perf-planner-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut planner = Planner::open(&dir, async_channel::unbounded().0).unwrap();
    let now = Local.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
    let (today, at) = (now.date_naive(), now.timestamp());
    let repeats = ["day", "weekday", "tue and sat", "month", "year"];
    for i in 0..ITEMS {
        let day = today + Days::new(i as u64 % 400) - Days::new(200);
        let text = match i % 10 {
            0 => format!("every {} from {day} 9:15 item {i}", repeats[i / 10 % 5]),
            1..5 => format!("{day} a note on number {i}"),
            _ => format!("{day} 14:30 call number {i}"),
        };
        planner.add(parse(&text, today, now, "").unwrap(), at);
    }
    let first = rn::calendar::grid(today)[0];
    let mut ranker = Ranker::default();
    let [mut month, mut due, mut all, mut found] = [const { Vec::new() }; 4];
    for _ in 0..50 {
        time(&mut month, || {
            (planner.marks::<GRID_DAYS>(first), planner.on(today))
        });
        time(&mut due, || (planner.next_due(at), planner.due(at)));
        time(&mut all, || agenda(planner.items(), "", at, &mut ranker));
        time(&mut found, || {
            agenda(planner.items(), "call number 7", at, &mut ranker)
        });
    }
    drop(planner);
    let _ = std::fs::remove_dir_all(&dir);
    check("month", BUDGET_MONTH_MS, false, month);
    check("due", BUDGET_DUE_MS, false, due);
    check("agenda", BUDGET_AGENDA_MS, false, all);
    check("agenda search", BUDGET_AGENDA_MS, false, found);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn long_details_are_styled_within_a_keystroke() {
    let part = "## Agenda\n- [x] send the **draft** to *Ana*\n- [ ] agree on `dates`\n\n> yes\n\n";
    let text = part.repeat(10_000 / part.len());
    let mut times = Vec::new();
    for _ in 0..100 {
        time(&mut times, || rn::markdown::source::looks(&text));
    }
    check("looks", BUDGET_LOOKS_MS, false, times);
}
