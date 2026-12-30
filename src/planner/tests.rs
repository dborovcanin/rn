use super::*;
use chrono::{DateTime, Local, TimeZone};

/// Wednesday, December 30, 2026, 10:00.
fn now() -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap()
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn draft(text: &str) -> Draft {
    parse(text, now().date_naive(), now(), "").unwrap()
}

fn titles(items: Vec<&Item>) -> Vec<&str> {
    items.into_iter().map(|item| item.title.as_str()).collect()
}

#[test]
fn a_day_lists_its_reminders_by_time_then_its_notes() {
    let mut planner = Planner::default();
    for text in [
        "friday note",
        "friday 14:00 late",
        "every weekday 9:30 standup",
        "saturday 8am other",
        "friday 8am early",
    ] {
        planner.add(draft(text), 0);
    }
    let friday = planner.on(day("2027-01-01"));
    assert_eq!(titles(friday), ["early", "standup", "late", "note"]);
    assert_eq!(titles(planner.on(day("2027-01-02"))), ["other"]);
    assert!(planner.on(day("2027-01-03")).is_empty());

    planner.skip(3, day("2027-01-04"));
    // From Monday, December 28.
    let marks: [bool; 10] = planner.marks(day("2026-12-28"));
    let days: String = marks
        .map(|mark| if mark { 'x' } else { '-' })
        .iter()
        .collect();
    assert_eq!(days, "---xxx--xx");
    for (i, mark) in marks.into_iter().enumerate() {
        let date = day("2026-12-28") + chrono::Days::new(i as u64);
        assert_eq!(!planner.on(date).is_empty(), mark, "{date}");
    }
}

#[test]
fn only_another_time_makes_an_edited_item_due_again() {
    let mut planner = Planner::default();
    let id = planner.add(draft("every weekday 9:30 standup"), 5);
    let start = planner.get(id).unwrap().day;
    planner.set_done(id, start, true);
    planner.edit(id, planner.get(id).unwrap().draft(), 6);
    planner.edit(
        id,
        Draft {
            title: "sync".into(),
            ..planner.get(id).unwrap().draft()
        },
        7,
    );
    let item = planner.get(id).unwrap();
    assert_eq!((item.title.as_str(), item.handled_until), ("sync", 5));
    assert!(item.is_done(start));
    planner.edit(id, draft("every day 9:30 sync"), 8);
    let item = planner.get(id).unwrap();
    assert!(!item.is_done(start));
    assert_eq!(item.handled_until, 8);
}
