//! End-to-end speed and memory of the real binary, in a headless sway (see
//! `common`). Release build only: `make perf`.
//!
//! Each figure has a budget about three times what was measured when it was
//! set, and 120 MB, the memory budget for everything, as the ceiling.
//! Raise a budget only with a reason in the commit message.

#![cfg(any(debug_assertions, feature = "diagnostics"))]

mod common;

use common::{Session, median_max};
use std::io::Write;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

/// `rn toggle` with no daemon running, until the window is shown: measured
/// 60-90 ms.
const BUDGET_COLD_START_MS: u64 = 300;
/// One `rn toggle` against a running daemon, client start included: the
/// cost of a key press. Measured 1.1 ms.
const BUDGET_TOGGLE_MS: u64 = 10;
/// One `rn open root <query>`: client, ranking and list update. Measured
/// 1.2 ms (files arrive later, from the search thread).
const BUDGET_QUERY_MS: u64 = 10;
/// `rn open <view>` from another view, of the same size or another.
/// Measured 3.6 ms and 4.1 ms; the window is drawn after the reply.
const BUDGET_SWITCH_MS: u64 = 10;
/// `rn open clipboard <query>` with 2000 entries recorded: client, ranking
/// and the list updated. Measured 1.3 ms.
const BUDGET_CLIPBOARD_MS: u64 = 10;
/// A key typed in a live script that prints 2000 rows: the runs before it
/// must not hold up the window. Measured 5 ms, 124 ms with a widget a row.
const BUDGET_LIVE_MS: u64 = 15;
/// PSS with the apps view listed: 80-120 MB for everything.
const BUDGET_PSS_MB: f64 = 120.0;
/// Anonymous memory gained over 40 show and hide cycles after warming up:
/// what a leak would show as.
const BUDGET_GROWTH_MB: f64 = 4.0;

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn cold_start_and_toggle_are_fast() {
    let session = Session::start();
    let (_, cold) = session.rn(&["toggle"]);
    eprintln!("perf cold start: {cold:?} (budget {BUDGET_COLD_START_MS} ms)");
    assert!(cold <= Duration::from_millis(BUDGET_COLD_START_MS));

    let times: Vec<Duration> = (0..40).map(|_| session.rn(&["toggle", "apps"]).1).collect();
    let (median, max) = median_max(times);
    eprintln!("perf toggle: median {median:?}, max {max:?} (budget {BUDGET_TOGGLE_MS} ms)");
    assert!(median <= Duration::from_millis(BUDGET_TOGGLE_MS));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn typing_a_query_is_fast() {
    let session = Session::start();
    session.rn(&["toggle"]);
    let mut times = Vec::new();
    for _ in 0..5 {
        for query in ["f", "fi", "fir", "fire", "firef", "", "t", "te", "ter"] {
            times.push(session.rn(&["open", "root", query]).1);
        }
    }
    let (median, max) = median_max(times);
    eprintln!("perf query: median {median:?}, max {max:?} (budget {BUDGET_QUERY_MS} ms)");
    assert!(median <= Duration::from_millis(BUDGET_QUERY_MS));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn going_to_a_view_of_another_size_is_fast() {
    let session = Session::start();
    let config = session.path("config/rn");
    std::fs::create_dir_all(&config).unwrap();
    for (sizes, calendar) in [
        ("equal", ""),
        ("two", "[views.calendar]\nwidth = 1200\nheight = 700\n"),
    ] {
        std::fs::write(config.join("config.toml"), calendar).unwrap();
        session.rn(&["open", "apps"]);
        session.rn(&["reload"]);
        let mut times = Vec::new();
        for _ in 0..12 {
            for view in ["calendar", "apps"] {
                times.push(session.rn(&["open", view]).1);
                // Each drawn before the next.
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        let (median, max) = median_max(times);
        eprintln!(
            "perf switch, {sizes} sizes: median {median:?}, max {max:?} (budget {BUDGET_SWITCH_MS} ms)"
        );
        assert!(median <= Duration::from_millis(BUDGET_SWITCH_MS));
    }
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn typing_in_a_live_script_is_fast() {
    let session = Session::start();
    // Rows in bursts, as rg prints them while it walks.
    common::add_script(
        &session,
        "live",
        "#!/usr/bin/env bash\n# @title Live\n# @mode live\n\
         for ((i = 0; i < 2000; i++)); do\n\
         printf '%s match %s\\tfile%s.rs\\n' \"$1\" $i $i\n\
         ((i % 100 == 99)) && sleep 0.005\n\
         done\nexit 0\n",
    );
    session.rn(&["run", "live"]);
    session.wait_titles("live rows", |rows| rows.len() == 2000);
    let mut times = Vec::new();
    let text = "needle in text";
    for _ in 0..3 {
        for end in 1..=text.len() {
            times.push(session.rn(&["type", &text[..end]]).1);
            // Every other key comes after the debounce, so runs overlap keys.
            let pause = if end % 2 == 0 { 170 } else { 90 };
            std::thread::sleep(Duration::from_millis(pause));
        }
    }
    let (median, max) = median_max(times);
    eprintln!("perf live: median {median:?}, max {max:?} (budget {BUDGET_LIVE_MS} ms)");
    assert!(median <= Duration::from_millis(BUDGET_LIVE_MS));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn memory_stays_in_budget_and_does_not_grow() {
    let session = Session::start();
    let cycle = |n: usize| {
        for _ in 0..n {
            session.rn(&["toggle", "apps"]);
            std::thread::sleep(Duration::from_millis(30));
            session.rn(&["toggle", "apps"]);
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    session.rn(&["toggle"]);
    std::thread::sleep(Duration::from_millis(300));
    let start = session.mem();
    cycle(10);
    let warm = session.mem();
    cycle(40);
    let after = session.mem();
    session.rn(&["open", "apps"]);
    std::thread::sleep(Duration::from_millis(500));
    let shown = session.mem();
    eprintln!(
        "perf memory: start {start:?}, warm {warm:?}, after 40 more {after:?}, apps shown {shown:?}"
    );
    let growth = after.anon - warm.anon;
    assert!(
        growth <= BUDGET_GROWTH_MB,
        "anonymous memory grew {growth:.1} MB over 40 show and hide cycles"
    );
    assert!(
        shown.pss <= BUDGET_PSS_MB,
        "PSS {:.1} MB is over the {BUDGET_PSS_MB} MB budget",
        shown.pss
    );
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn searching_a_full_clipboard_history_is_fast() {
    let session = Session::start();
    let mut store = rn::clipboard::Store::open(&session.path("data").join("rn")).unwrap();
    let limits = rn::clipboard::Limits {
        max_entries: 2000,
        max_total: 200 << 20,
    };
    for i in 0..2000 {
        let text = format!("entry {i} cargo build --release https://example.org/{i}");
        store
            .insert("text/plain", text.as_bytes(), i, limits)
            .unwrap();
    }
    drop(store);
    session.rn(&["toggle"]);
    let mut times = Vec::new();
    for _ in 0..5 {
        for query in ["", "c", "ca", "car", "cargo", "", "e", "en", "entry 1"] {
            times.push(session.rn(&["open", "clipboard", query]).1);
        }
    }
    let (median, max) = median_max(times);
    eprintln!(
        "perf clipboard view: median {median:?}, max {max:?} (budget {BUDGET_CLIPBOARD_MS} ms)"
    );
    assert!(median <= Duration::from_millis(BUDGET_CLIPBOARD_MS));
    std::thread::sleep(Duration::from_millis(500));
    let mem = session.mem();
    eprintln!("perf clipboard view memory: {mem:?}");
    assert!(mem.pss <= BUDGET_PSS_MB);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build: make perf")]
fn large_dmenu_releases_memory_after_close() {
    let session = Session::start();
    session.rn(&["open", "apps"]);
    std::thread::sleep(Duration::from_millis(400));
    let baseline = session.mem();
    let mut input = Vec::new();
    for i in 0..100_000 {
        writeln!(input, "item {i:06} example menu row").unwrap();
    }
    let start = Instant::now();
    let mut menu = session
        .command(common::RN)
        .arg("dmenu")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    menu.stdin.take().unwrap().write_all(&input).unwrap();
    session.wait_titles("large dmenu", |rows| rows.len() == 2000);
    let ready = start.elapsed();
    // Allow GTK to lay out the initial list before timing a warm query.
    std::thread::sleep(Duration::from_millis(400));
    let (_, query) = session.rn(&["type", "example"]);
    let shown = session.mem();
    session.rn(&["type", "item 099999"]);
    session.rn(&["press", "Return"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while menu.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = menu.kill();
            let _ = menu.wait();
            panic!("dmenu did not finish the pending pick");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let picked = menu.wait_with_output().unwrap();
    assert!(picked.status.success());
    assert_eq!(picked.stdout, b"item 099999 example menu row\n");
    std::thread::sleep(Duration::from_millis(500));
    let hidden = session.mem();
    eprintln!(
        "perf dmenu: {ready:?} to rows, query {query:?}, baseline {baseline:?}, shown {shown:?}, hidden {hidden:?}"
    );
    assert!(hidden.pss <= BUDGET_PSS_MB);
    assert!(hidden.anon - baseline.anon <= 25.0);
}
