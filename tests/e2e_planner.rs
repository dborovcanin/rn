//! The planner end to end: a real daemon in a private sway, with a
//! `notify-send` that writes down what it is asked to show.

mod common;

use chrono::{Local, NaiveDateTime, TimeDelta, Timelike};
use common::Session;
use rn::planner::{Draft, Planner};
use std::time::{Duration, Instant};

/// Has `notify-send` add a line with its arguments to `~/notified`. It fails
/// while there is a `~/down`, and answers with what `~/answer` says.
fn fake_notify_send(session: &mut Session) {
    use std::os::unix::fs::PermissionsExt;
    let bin = session.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("notify-send");
    let script = r#"#!/bin/sh
line=$(printf '%s|' "$@" | tr '\n' '~')
echo "$line" >> "$HOME/notified"
[ -e "$HOME/down" ] && exit 1
echo 7
[ -e "$HOME/answer" ] && cat "$HOME/answer"
exit 0
"#;
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let search = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    session.set_env("PATH", &search);
}

/// The planner of a session whose daemon is not running.
fn planner(session: &Session) -> Planner {
    let failed = async_channel::unbounded().0;
    Planner::open(&session.path("data/rn"), failed).unwrap()
}

/// Adds a reminder `seconds` from now, as if long before that.
fn add(planner: &mut Planner, title: &str, seconds: i64) -> (i64, NaiveDateTime) {
    let at = (Local::now().naive_local() + TimeDelta::seconds(seconds))
        .with_nanosecond(0)
        .unwrap();
    let draft = Draft {
        title: title.into(),
        day: at.date(),
        time: Some(at.time()),
        repeat: None,
        day_named: true,
    };
    (planner.add(draft, 0), at)
}

/// The lines of `~/notified`, once there are `count`.
fn notified(session: &Session, count: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(session.path("home/notified")).unwrap_or_default();
        let lines: Vec<String> = text.lines().map(String::from).collect();
        if lines.len() >= count {
            assert_eq!(lines.len(), count, "{lines:#?}");
            return lines;
        }
        assert!(Instant::now() < deadline, "{count} wanted: {lines:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Starts the daemon without showing its window.
fn start_daemon(session: &Session) {
    session.rn(&["clip", "pause"]);
}

/// Ends the daemon, after which everything is stored.
fn quit(session: &Session) {
    session.rn(&["quit"]);
}

#[test]
fn a_reminder_is_shown_once_and_at_its_time() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    let mut prepared = planner(&session);
    let (id, at) = add(&mut prepared, "--Call <Ana>", 3);
    prepared.set_details(id, "Ask about\n<b> & the invoice");
    drop(prepared);
    start_daemon(&session);
    let shown = &notified(&session, 1)[0];
    let now = Local::now().naive_local();
    assert!(
        now >= at && now < at + TimeDelta::milliseconds(1500),
        "{now} for {at}"
    );
    let time = at.format("%H:%M");
    let text = format!("|--|--Call <Ana>|{time}~Ask about~&lt;b&gt; &amp; the invoice|");
    assert!(shown.ends_with(&text), "{shown}");
    assert!(shown.contains("|--urgency=critical|") && shown.contains("|--action=done=Done|"));

    quit(&session);
    start_daemon(&session);
    std::thread::sleep(Duration::from_millis(700));
    notified(&session, 1);
}

#[test]
fn missed_reminders_come_together_and_open_the_calendar() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    std::fs::write(session.path("home/answer"), "default\n").unwrap();
    let mut prepared = planner(&session);
    let (_, first) = add(&mut prepared, "rent & bills", -3 * 24 * 3600);
    add(&mut prepared, "dentist", -7200);
    drop(prepared);
    start_daemon(&session);
    let shown = &notified(&session, 1)[0];
    assert!(shown.contains("|--|2 missed reminders|"), "{shown}");
    let line = first.format("|%a %-d %b %H:%M  rent &amp; bills~");
    assert!(shown.contains(&line.to_string()), "{shown}");
    session.wait_titles("the calendar", |rows| !rows.is_empty());
    quit(&session);
    let planner = planner(&session);
    assert_eq!(planner.due(rn::clipboard::now()), []);
}

#[test]
fn a_reminder_is_snoozed_or_ticked_off_from_its_notification() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    let mut prepared = planner(&session);
    let (call, at) = add(&mut prepared, "call", -600);
    drop(prepared);
    std::fs::write(session.path("home/answer"), "snooze-60\n").unwrap();
    start_daemon(&session);
    let missed = &notified(&session, 1)[0];
    assert!(missed.contains("|call|Missed "), "{missed}");
    // The answer comes right after.
    std::thread::sleep(Duration::from_millis(300));
    quit(&session);
    let mut snoozed = planner(&session);
    let left = snoozed.get(call).unwrap().snoozed_until.unwrap() - rn::clipboard::now();
    assert!((3580..=3600).contains(&left), "{left}");

    // As if the hour were over.
    snoozed.snooze(call, rn::clipboard::now() - 1);
    drop(snoozed);
    std::fs::write(session.path("home/answer"), "done\n").unwrap();
    start_daemon(&session);
    notified(&session, 2);
    std::thread::sleep(Duration::from_millis(300));
    quit(&session);
    let planner = planner(&session);
    let item = planner.get(call).unwrap();
    assert!(item.is_done(at.date()) && item.snoozed_until.is_none());
}

#[test]
fn a_reminder_is_tried_again_until_it_is_shown() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    std::fs::write(session.path("home/down"), "").unwrap();
    let mut prepared = planner(&session);
    add(&mut prepared, "call", -5);
    drop(prepared);
    start_daemon(&session);
    // With actions, then without.
    let tried = notified(&session, 2);
    assert!(tried[0].contains("--action=") && !tried[1].contains("--action="));
    std::fs::remove_file(session.path("home/down")).unwrap();
    notified(&session, 3);
}

#[test]
fn a_planner_that_cannot_be_read_is_told_of() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    std::fs::create_dir_all(session.path("data/rn")).unwrap();
    std::fs::write(
        session.path("data/rn/planner.db"),
        "not a database, but text",
    )
    .unwrap();
    start_daemon(&session);
    let told = &notified(&session, 1)[0];
    assert!(told.contains("|Planner|There are no reminders: "), "{told}");
}
