//! Any text typed for the planner is read without panicking. What it makes of
//! it, written out to edit, reads back as the same item on any selected day,
//! and a repeat's rule as the same repeat.
#![no_main]
use chrono::{DateTime, Days, Local, NaiveDate};
use libfuzzer_sys::fuzz_target;
use rn::planner::{Draft, Repeat, parse};

fuzz_target!(|text: &str| {
    // Wednesday, December 30, 2026, in the morning.
    let now = DateTime::from_timestamp(1_798_621_240, 0).unwrap().with_timezone(&Local);
    let selected = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
    let Some(draft) = parse(text, selected, now, "%d. %B %Y.") else {
        return;
    };
    if let Some(repeat) = draft.repeat {
        assert_eq!(Repeat::from_rule(&repeat.rule(draft.day), draft.day), Some(repeat));
        assert!(repeat.falls_on(draft.day, draft.day), "{draft:?}");
        let after = draft.day.checked_add_days(Days::new(1));
        if let Some(next) = after.and_then(|after| repeat.next(draft.day, after)) {
            assert!(next > draft.day && repeat.last(draft.day, next) == Some(next), "{draft:?}");
        }
    }
    if draft.is_complete() {
        let line = draft.line();
        let again = parse(&line, NaiveDate::from_ymd_opt(2020, 2, 29).unwrap(), now, "%d. %B %Y.");
        assert_eq!(again, Some(Draft { day_named: true, exactly: None, ..draft }), "{line:?}");
    }
});
