//! The planner's speed with a thousand items, a tenth of them repeating.
//! Release build only: `make perf`. Budgets are about three times what was
//! measured when set; raise one only with a reason in the commit.

mod common;

use chrono::{Days, Local, TimeZone};
use common::Session;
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

/// Finding text in what `rem:` lists, with a thousand characters of details
/// in each. Measured 1.4 ms.
const BUDGET_DETAILS_MS: f64 = 5.0;
/// Finding how each part of 10,000 characters of details looks, for one key.
const BUDGET_LOOKS_MS: f64 = 1.0;
/// A key in the window, which draws it later: one that edits the same
/// details, and one that searches a thousand items like that, until they are
/// listed. Measured 3 ms and 5 ms.
const BUDGET_EDIT_MS: f64 = 10.0;
const BUDGET_SEARCH_MS: f64 = 15.0;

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
    let [mut month, mut due, mut all, mut found, mut details] = [const { Vec::new() }; 5];
    for _ in 0..50 {
        time(&mut month, || {
            (planner.marks::<GRID_DAYS>(first), planner.on(today))
        });
        time(&mut due, || (planner.next_due(at), planner.due(at)));
        time(&mut all, || {
            agenda(planner.items(), planner.texts(), "", at, &mut ranker).unwrap()
        });
        time(&mut found, || {
            agenda(
                planner.items(),
                planner.texts(),
                "call number 7",
                at,
                &mut ranker,
            )
            .unwrap()
        });
    }
    fill_details(&mut planner);
    for _ in 0..50 {
        time(&mut details, || {
            agenda(planner.items(), planner.texts(), "zurka", at, &mut ranker).unwrap()
        });
    }
    drop(planner);
    let _ = std::fs::remove_dir_all(&dir);
    check("details search", BUDGET_DETAILS_MS, false, details);
    check("month", BUDGET_MONTH_MS, false, month);
    check("due", BUDGET_DUE_MS, false, due);
    check("agenda", BUDGET_AGENDA_MS, false, all);
    check("agenda search", BUDGET_AGENDA_MS, false, found);
}

/// Gives every item 1,000 characters, one word of them its own.
fn fill_details(planner: &mut Planner) {
    let text = "Pozovi Anu i Čedu, pitaj za račun; ".repeat(1_000 / 35);
    let ids: Vec<i64> = planner.items().iter().map(|item| item.id).collect();
    for id in ids {
        planner.set_details(id, &format!("{text}Žurka{id}"));
    }
}

/// 10,000 characters of Markdown.
fn long_details() -> String {
    let part = "## Agenda\n- [x] send the **draft** to *Ana*\n- [ ] agree on `dates`\n\n> yes\n\n";
    part.repeat(10_000 / part.len())
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn long_details_are_edited_and_searched_within_a_keystroke() {
    let session = Session::start();
    let failed = async_channel::unbounded().0;
    let mut planner = Planner::open(&session.path("data/rn"), failed).unwrap();
    let now = Local::now();
    for i in 0..ITEMS {
        let text = format!("2030-01-{:02} 14:30 call number {i}", 1 + i % 28);
        let draft = parse(&text, now.date_naive(), now, "").unwrap();
        planner.add(draft, i64::MAX);
    }
    fill_details(&mut planner);
    drop(planner);
    // Until its rows are listed; asking for that takes about 1 ms.
    let find = |query: &str| {
        let start = Instant::now();
        session.rn(&["type", query]);
        while session.rn(&["mem"]).0.contains("settled false") {
            assert!(start.elapsed() < Duration::from_secs(5), "{query}");
        }
        (start.elapsed(), session.rows().len())
    };
    let mut search = Vec::new();
    for (view, key) in [("reminders", None), ("calendar", Some("slash"))] {
        session.rn(&["open", view, ""]);
        session.wait_titles(view, |rows| !rows.is_empty() || key.is_some());
        key.map(|key| session.rn(&["press", key]));
        for query in ["zurka", "zurka1", "call", "nothing"].repeat(5) {
            let (took, rows) = find(query);
            assert_eq!(rows == 0, query == "nothing", "{query} in {view}");
            search.push(took);
        }
    }
    session.rn(&["open", "reminders", ""]);
    find("call");
    session.rn(&["press", "Tab"]);
    session.rn(&["type", &long_details()]);
    let edit = (0..21).map(|_| {
        let (told, took) = session.rn(&["press", "ctrl+t"]);
        assert_eq!(told, "", "the key edits the details");
        took
    });
    let edit = edit.collect();
    check("edit", BUDGET_EDIT_MS, false, edit);
    check("search", BUDGET_SEARCH_MS, false, search);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn long_details_are_styled_within_a_keystroke() {
    let text = long_details();
    let mut times = Vec::new();
    for _ in 0..100 {
        time(&mut times, || rn::markdown::source::looks(&text));
    }
    check("looks", BUDGET_LOOKS_MS, false, times);
}
