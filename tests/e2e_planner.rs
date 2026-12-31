//! The planner end to end: a real daemon in a private sway, with a
//! `notify-send` that writes down what it is asked to show.

mod common;

use chrono::{Local, NaiveDateTime, TimeDelta, TimeZone, Timelike};
use common::Session;
use rn::planner::{Draft, Planner, Repeat};
use std::time::{Duration, Instant};

/// Has `notify-send` add a line with its arguments to `~/notified`. It fails
/// while there is a `~/down`, as the real one does without a service, and
/// answers with what `~/answer` says, once there is one if there is a `~/wait`.
fn fake_notify_send(session: &mut Session) {
    use std::os::unix::fs::PermissionsExt;
    let bin = session.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("notify-send");
    let script = r#"#!/bin/sh
line=$(printf '%s|' "$@" | tr '\n' '~')
echo "$line" >> "$HOME/notified"
if [ -e "$HOME/down" ]; then
    case "$line" in *--print-id*) echo 0 ;; esac
    exit 1
fi
echo 7
while [ -e "$HOME/wait" ] && ! [ -e "$HOME/answer" ]; do sleep 0.02; done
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

/// The rows once what is typed was searched for.
fn listed(session: &Session) -> Vec<[String; 3]> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.rn(&["mem"]).0.contains("settled false") {
        assert!(Instant::now() < deadline, "the search never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
    session.rows()
}

fn details(planner: &Planner, id: i64) -> String {
    planner.texts().of(planner.get(id).unwrap()).unwrap()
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
        exactly: None,
    };
    (planner.add(draft, 0), at)
}

/// Adds what `text` says, as typed on Wednesday, December 30, 2026.
fn add_text(planner: &mut Planner, text: &str) -> i64 {
    let now = Local.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
    let draft = rn::planner::parse(text, now.date_naive(), now, "").unwrap();
    // Shown already, whenever the test runs.
    planner.add(draft, i64::MAX)
}

fn configure(session: &Session, text: &str) {
    std::fs::create_dir_all(session.path("config/rn")).unwrap();
    std::fs::write(session.path("config/rn/config.toml"), text).unwrap();
}

/// `about` without when the item was edited, with which it starts.
fn unedited(about: &str) -> &str {
    match about.strip_prefix("edited ") {
        Some(edited) => edited.split_once(" · ").map_or("", |(_, rest)| rest),
        None => about,
    }
}

/// The rows, each as `title|subtitle|accessory`, but not when items were
/// edited.
fn unedited_rows(session: &Session) -> Vec<String> {
    let rows = listed(session);
    let rows = rows.iter();
    rows.map(|[a, b, c]| [a, unedited(b), c].join("|"))
        .collect()
}

/// The rows once `done` accepts them, each as `unedited_rows`.
fn wait_rows(session: &Session, done: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let rows = unedited_rows(session);
        if done(&rows) {
            return rows;
        }
        assert!(Instant::now() < deadline, "{rows:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The footer's status.
fn status(session: &Session) -> String {
    let (footer, _) = session.rn(&["footer"]);
    footer.split('\t').nth(1).unwrap_or_default().to_string()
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
    let icon = session.path("data/icons/hicolor/32x32/apps/rn.png");
    std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
    std::fs::write(&icon, "").unwrap();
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
    assert!(shown.contains(&format!("|--icon={}|", icon.display())));

    quit(&session);
    start_daemon(&session);
    std::thread::sleep(Duration::from_millis(700));
    notified(&session, 1);
}

#[test]
fn many_reminders_at_once_are_each_shown_once() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    // Up until the end.
    std::fs::write(session.path("home/wait"), "").unwrap();
    let mut prepared = planner(&session);
    let mut titles: Vec<String> = (0..30).map(|i| format!("|call {i}|")).collect();
    add(&mut prepared, "call 0", 2);
    for i in 1..titles.len() {
        let draft = prepared.get(1).unwrap().draft();
        let title = format!("call {i}");
        prepared.add(Draft { title, ..draft }, 0);
    }
    drop(prepared);
    start_daemon(&session);
    for line in notified(&session, titles.len()) {
        titles.retain(|title| !line.contains(title));
    }
    assert!(titles.is_empty(), "{titles:?}");
    quit(&session);
    std::fs::write(session.path("home/answer"), "").unwrap();
    let due = planner(&session).due(rn::clipboard::now());
    assert_eq!(due, []);
}

/// No program can be given an argument as long as these.
#[test]
fn a_reminder_with_a_long_title_and_details_is_shown() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    let mut prepared = planner(&session);
    let (id, _) = add(&mut prepared, &"čaj ".repeat(50_000), 1);
    prepared.set_details(id, &"a < b & c ".repeat(20_000));
    drop(prepared);
    start_daemon(&session);
    let shown = &notified(&session, 1)[0];
    assert!(shown.contains("|čaj čaj ") && shown.contains("~a &lt; b &amp; c a "));
    assert!(shown.ends_with("…|") && shown.len() < 10_000, "{shown}");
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
fn an_answer_to_what_was_planned_anew_since_changes_nothing() {
    for answer in ["done\n", "snooze-60\n"] {
        let Some(mut session) = Session::try_start() else {
            return;
        };
        fake_notify_send(&mut session);
        std::fs::write(session.path("home/wait"), "").unwrap();
        let mut prepared = planner(&session);
        let (call, at) = add(&mut prepared, "call", -600);
        drop(prepared);
        start_daemon(&session);
        notified(&session, 1);
        session.rn(&["open", "calendar", &at.date().to_string()]);
        session.rn(&["press", "Return"]);
        session.rn(&["press", "Return"]);
        session.rn(&["press", "ctrl+d"]);
        session.rn(&["type", "2030-01-07 9:00"]);
        session.rn(&["press", "Escape"]);
        std::fs::write(session.path("home/answer"), answer).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        quit(&session);
        let planner = planner(&session);
        let item = planner.get(call).unwrap();
        assert_eq!(item.draft().line(), "2030-01-07 09:00 call");
        assert!(!item.is_done(item.day), "{answer}");
        assert_eq!(item.snoozed_until, None, "{answer}");
    }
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

/// The day selected, then its rows. The time of day is left out, and that day
/// in the rows on it.
fn shown(session: &Session) -> Vec<String> {
    let mut rows = wait_rows(session, |rows| !rows.is_empty());
    rows[0] = leave_out_day(&mut rows);
    rows
}

/// Leaves the day selected, which it returns, out of the rows on it.
fn leave_out_day(rows: &mut [String]) -> String {
    let day = rows[0].split('|').next().unwrap().to_string();
    for row in &mut rows[1..] {
        let (about, when) = row.rsplit_once('|').unwrap();
        let (mark, when) = when.split_at(usize::from(when.starts_with('*')));
        if let Some(time) = when.strip_prefix(&day) {
            *row = format!("{about}|{mark}{}", time.trim_start());
        }
    }
    day
}

/// `rows` without those of other days, whose day is named: overdue or to come.
fn of_day(mut rows: Vec<String>) -> Vec<String> {
    rows.retain(|row| {
        let when = row.rsplit('|').next().unwrap().trim_start_matches('*');
        let time = when.len() == 5 && when.as_bytes()[2] == b':';
        !row.contains('|') || time || ["", "Add", "Save", "Copy"].contains(&when)
    });
    rows
}

#[test]
fn a_day_lists_its_items_beside_the_month() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    let call = add_text(&mut prepared, "2027-01-04 14:00 call Ana");
    prepared.set_details(call, "\nAsk about the invoice\nand more");
    add_text(&mut prepared, "2027-01-04 buy milk");
    let standup = add_text(&mut prepared, "every weekday from 2027-01-04 9:30 standup");
    prepared.set_done(standup, "2027-01-05".parse().unwrap(), true);
    drop(prepared);
    session.rn(&["open", "calendar", "2027-01-04"]);
    let day = [
        "2027-01-04",
        "standup|every weekday|09:30",
        "call Ana|Ask about the invoice / and more|14:00",
        "buy milk||",
    ];
    // A date typed lists what is planned then.
    wait_rows(&session, |rows| rows.len() == 4);
    assert_eq!(of_day(shown(&session)), day);

    let press = |key: &str| {
        session.rn(&["press", key]);
        of_day(shown(&session))
    };
    // Into the list, and through it.
    assert_eq!(press("Return")[1], "standup|every weekday|*09:30");
    assert_eq!(
        press("Down")[2],
        "call Ana|Ask about the invoice / and more|*14:00"
    );
    assert_eq!(press("ctrl+n")[3], "buy milk||*");
    let tuesday = ["2027-01-05", "standup|every weekday|*09:30"];
    assert_eq!(press("Right"), tuesday);
    assert_eq!(press("Left")[0], "2027-01-04");
    // Back in the month, where the same keys change the day.
    assert_eq!(press("BackSpace"), day);
    assert_eq!(press("Down")[0], "2027-01-11");
    assert_eq!(press("ctrl+p"), day);
    assert_eq!(press("Left"), ["2027-01-03"]);
    // Through a day without items the list stays the one with the keys.
    press("Right");
    press("Return");
    assert_eq!(press("Left"), ["2027-01-03"]);
    assert_eq!(press("Right")[1], "standup|every weekday|*09:30");
    // An emptied field shows the day selected, not today.
    press("Tab");
    session.rn(&["type", "2024-02-29"]);
    assert_eq!(of_day(shown(&session))[0], "2024-02-29");
    session.rn(&["type", ""]);
    assert_eq!(of_day(shown(&session)), day);
    session.rn(&["type", "3pm GMT to CET"]);
    wait_rows(&session, |rows| rows[0].ends_with("*Copy"));
    session.rn(&["type", ""]);
    assert_eq!(of_day(shown(&session)), day);

    session.rn(&["press", "Return"]);
    session.rn(&["press", "ctrl+c"]);
    let copied = session.command("wl-paste").arg("-n").output().unwrap();
    assert_eq!(copied.stdout, b"2027-01-04");
}

#[test]
fn tab_goes_from_the_field_to_the_list_and_back() {
    let Some(session) = Session::try_start() else {
        return;
    };
    // The least width with room for both.
    let config = "[footer]\ndate_format = \"%F\"\n[window]\nwidth = 640\nheight = 500\n";
    configure(&session, config);
    let mut prepared = planner(&session);
    add(&mut prepared, "send invoice", 2 * 24 * 3600);
    add_text(&mut prepared, "2030-01-07 buy milk");
    drop(prepared);
    let selected = |command: &str, text: &str| -> Option<String> {
        session.rn(&[command, text]);
        let rows = listed(&session);
        let row = rows[1..].iter().find(|row| row[2].starts_with('*'));
        row.map(|row| row[0].clone())
    };
    let some = |title: &str| Some(title.to_string());
    session.rn(&["open", "calendar", ""]);
    selected("type", "2030-01-07");
    assert_eq!(selected("press", "Tab"), some("buy milk"));
    assert!(session.rn(&["footer"]).0.contains("Month Tab"));
    assert_eq!(selected("press", "Tab"), None);
    assert!(session.rn(&["footer"]).0.contains("List Tab"));
    assert!(session.rn(&["mem"]).0.contains("surface 640x500,"));
    assert_eq!(selected("press", "shift+ISO_Left_Tab"), some("buy milk"));
    assert_eq!(selected("press", "ISO_Left_Tab"), None);
    // The arrows change the day again. Without items of its own, those of
    // others are listed.
    selected("press", "Left");
    assert_eq!(listed(&session)[0][0], "2030-01-06");
    assert_eq!(selected("press", "Tab"), some("send invoice"));
    selected("press", "Return");
    assert_eq!(listed(&session)[0][2], "send invoice");
    selected("press", "Escape");
    // What is typed there is searched in every item; Escape shows the month.
    selected("type", "milk");
    let found: Vec<_> = session
        .rows()
        .into_iter()
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(found, ["buy milk"]);
    selected("press", "Escape");
    assert!(calendar_date(&session).is_some());
    // An item being typed is not lost.
    selected("type", "call Ana");
    selected("press", "Tab");
    assert_eq!(listed(&session)[1][0], "call Ana");
}

#[test]
fn what_is_overdue_and_to_come_is_below_the_day() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    let day = 24 * 3600;
    add(&mut prepared, "call Ana", -2 * day);
    let (_, at) = add(&mut prepared, "send invoice", 2 * day);
    add_text(&mut prepared, "every day 23:59 stretch");
    drop(prepared);
    let titles = || -> Vec<String> {
        let rows = listed(&session);
        rows[1..].iter().map(|r| r[0].clone()).collect()
    };
    let headings = |expected: &str| {
        let (mem, _) = session.rn(&["mem"]);
        assert!(mem.trim_end().ends_with(expected), "{mem}");
    };
    session.rn(&["open", "calendar"]);
    assert_eq!(titles(), ["stretch", "call Ana", "send invoice"]);
    headings("headings Overdue | To come");
    // On its own day it is only there, and a repeat is not told of twice.
    session.rn(&["open", "calendar", &at.date().to_string()]);
    session.rn(&["press", "Return"]);
    assert_eq!(titles(), ["send invoice", "stretch", "call Ana"]);
    headings("headings Overdue");
    // Another day selects one of its own, not what took the row's place.
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Right"]);
    let when = format!("*{} 23:59", at.date().succ_opt().unwrap());
    assert_eq!(listed(&session)[1][2], when);
    assert_eq!(titles()[0], "stretch");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "a release build waits a minute")]
fn a_window_hidden_for_a_while_lets_go_of_its_rows() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    for i in 0..150 {
        add(&mut prepared, &format!("item {i}"), (i + 2) * 24 * 3600);
    }
    drop(prepared);
    // Those that the window has, hidden or not.
    let held = || -> usize {
        let told = session.rn(&["mem"]).0;
        let count = told.split(", rows ").nth(1).unwrap();
        count.split(',').next().unwrap().parse().unwrap()
    };
    for view in ["calendar", "reminders", "emoji"] {
        // But for the calendar's first, which has the time.
        let rows = || listed(&session).split_off(usize::from(view == "calendar"));
        session.rn(&["open", view, ""]);
        let shown = rows();
        assert!(shown.len() > 20, "{view}: {} rows", shown.len());
        session.rn(&["press", "Escape"]);
        // Not at once: it may be shown again soon.
        assert!(held() > 20, "{view}");
        let hidden = Instant::now();
        while held() > 0 {
            assert!(hidden.elapsed() < Duration::from_secs(10), "{view}");
            std::thread::sleep(Duration::from_millis(50));
        }
        session.rn(&["open", view, ""]);
        assert_eq!(rows(), shown, "{view}");
        session.rn(&["press", "Escape"]);
    }
}

#[test]
fn a_long_list_goes_on_as_the_selection_moves_down() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    for i in 0..150 {
        add(&mut prepared, &format!("item {i}"), (i + 2) * 24 * 3600);
    }
    drop(prepared);
    let selected = || -> Option<(usize, String)> {
        let rows = listed(&session);
        let at = rows.iter().position(|row| row[2].starts_with('*'))?;
        Some((at, rows[at][0].clone()))
    };
    let down = |count: usize| (0..count).for_each(|_| drop(session.rn(&["press", "Down"])));
    // Beside the month; the date is the first of the rows told.
    session.rn(&["open", "calendar", ""]);
    let first = listed(&session).len();
    assert!(first < 100, "{first} rows made at once");
    session.rn(&["press", "Tab"]);
    down(120);
    assert_eq!(selected(), Some((121, "item 120".into())));
    // Ticked off it goes, and the next is in its place.
    session.rn(&["press", "space"]);
    assert_eq!(selected(), Some((121, "item 121".into())));
    down(200);
    assert_eq!(selected(), Some((149, "item 149".into())));
    assert_eq!(listed(&session).len(), 150);
    // What a search lists, the ticked off item last, and back there after an edit.
    session.rn(&["press", "slash"]);
    assert!(listed(&session).len() < 100);
    down(130);
    assert_eq!(selected(), Some((130, "item 131".into())));
    session.rn(&["press", "Return"]);
    session.rn(&["press", "Escape"]);
    assert_eq!(selected(), Some((130, "item 131".into())));
    // So it is on a day with as many.
    session.rn(&["quit"]);
    let mut prepared = planner(&session);
    for i in 0..80 {
        add_text(&mut prepared, &format!("2020-03-02 note {i}"));
    }
    drop(prepared);
    session.rn(&["open", "calendar", "2020-03-02"]);
    session.rn(&["press", "Tab"]);
    down(70);
    session.rn(&["press", "Return"]);
    session.rn(&["press", "Escape"]);
    assert_eq!(selected(), Some((71, "note 70".into())));
    // And the reminders.
    session.rn(&["open", "reminders", ""]);
    assert!(listed(&session).len() < 100);
    down(200);
    assert_eq!(selected(), Some((148, "item 149".into())));
    session.rn(&["press", "space"]);
    assert_eq!(selected(), Some((147, "item 148".into())));
}

#[test]
fn a_narrow_window_shows_the_month_or_the_list() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let config = "[footer]\ndate_format = \"%F\"\n";
    let narrow = format!("{config}[window]\nwidth = 420\nheight = 440\n");
    configure(&session, &narrow);
    let mut prepared = planner(&session);
    add_text(&mut prepared, "2027-01-04 buy milk");
    drop(prepared);
    session.rn(&["open", "calendar", "2027-01-04"]);
    assert_eq!(shown(&session), ["2027-01-04"]);
    session.rn(&["press", "Return"]);
    assert_eq!(shown(&session), ["2027-01-04", "buy milk||*"]);
    assert!(session.rn(&["mem"]).0.contains("surface 420x440,"));
    session.rn(&["press", "Return"]);
    session.rn(&["type", "buy milk\nTwo bottles"]);
    assert_eq!(listed(&session).len(), 1);
    assert!(session.rn(&["mem"]).0.contains("surface 420x440,"));
    session.rn(&["press", "Escape"]);
    assert_eq!(shown(&session)[1], "buy milk|Two bottles|*");
    session.rn(&["press", "Right"]);
    assert_eq!(shown(&session), ["2027-01-05"]);
    session.rn(&["press", "BackSpace"]);
    assert_eq!(shown(&session), ["2027-01-05"]);
    session.rn(&["press", "Left"]);
    assert_eq!(shown(&session), ["2027-01-04"]);
    configure(&session, config);
    session.rn(&["reload"]);
    wait_rows(&session, |rows| rows.len() == 2);
}

/// Opens the calendar on Monday, January 7, 2030, which has nothing planned.
fn open_monday(session: &Session) {
    session.rn(&["open", "calendar", "2030-01-07"]);
    session.rn(&["press", "Return"]);
    assert_eq!(status(session), "Nothing planned: type to add");
    assert_eq!(shown(session), ["2030-01-07"]);
}

#[test]
fn typing_adds_to_the_selected_day() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    open_monday(&session);
    let row = |text: &str| {
        session.rn(&["type", text]);
        let rows = of_day(shown(&session));
        // The month stays, with one row for what is typed.
        assert_eq!(rows.len(), 2, "{text}: {rows:?}");
        assert_eq!(rows[0], "2030-01-07", "{text}");
        rows[1].clone()
    };
    let text = "9:30am call Ana";
    for end in 1..text.len() {
        row(&text[..end]);
    }
    let when = "Mon 7 Jan 2030 09:30";
    assert_eq!(row("9:30am"), format!("{when}|Type what it is|*"));
    assert_eq!(row("9:30am "), format!("{when}|Type what it is|*"));
    assert_eq!(row("30"), "30|Not a date|*");
    session.rn(&["press", "Return"]);
    assert_eq!(row(text), format!("call Ana|{when}|*Add"));
    session.rn(&["press", "Return"]);
    assert_eq!(status(&session), format!("Added: {when}"));
    assert_eq!(of_day(shown(&session)), ["2030-01-07", "call Ana||09:30"]);
    // Its day is there too, and when it was edited.
    let [_, edited, when] = &listed(&session)[1];
    assert_eq!(when, "2030-01-07 09:30");
    assert!(edited.starts_with("edited ") && edited.len() == "edited 09:30".len());

    // Emptied, the field adds to the same day.
    session.rn(&["type", "buy milk"]);
    let note = "buy milk|Mon 7 Jan 2030|*Add";
    assert_eq!(of_day(shown(&session))[1..], [note, "call Ana||09:30"]);
    session.rn(&["press", "Return"]);
    // And a day in the text is where it goes.
    session.rn(&["type", "every monday from 2030-01-08 10:00 standup"]);
    let standup = "standup|Mon 14 Jan 2030 10:00, every monday|*Add";
    assert_eq!(of_day(shown(&session)), ["2030-01-14", standup]);
    session.rn(&["press", "Return"]);
    let monday = ["2030-01-14", "standup|every monday|10:00"];
    assert_eq!(of_day(shown(&session)), monday);

    // What the calendar answers is no item.
    session.rn(&["type", "9am GMT to UTC"]);
    wait_rows(&session, |rows| rows[0].ends_with("*Copy"));
    session.rn(&["type", ""]);
    assert_eq!(of_day(shown(&session)), monday);

    quit(&session);
    let items = planner(&session);
    let lines: Vec<String> = items.items().iter().map(|i| i.draft().line()).collect();
    let expected = [
        "2030-01-07 09:30 call Ana",
        "2030-01-07 buy milk",
        "every monday from 2030-01-14 10:00 standup",
    ];
    assert_eq!(lines, expected);
}

#[test]
fn the_calendar_keys_move_what_is_typed() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    open_monday(&session);
    let press = |key: &str| {
        session.rn(&["press", key]);
        shown(&session)
    };
    session.rn(&["type", "9am call"]);
    let call = "call|Mon 14 Jan 2030 09:00|*Add";
    assert_eq!(press("Down"), ["2030-01-14", call]);
    session.rn(&["type", "2030-01-09 9am call"]);
    let call = "call|Wed 16 Jan 2030 09:00|*Add";
    assert_eq!(press("Down"), ["2030-01-16", call]);
    // Nothing typed yet but when.
    session.rn(&["type", "2030-01-09 9am"]);
    let call = "Wed 2 Jan 2030 09:00|Type what it is|*";
    assert_eq!(press("Up"), ["2030-01-02", call]);
    session.rn(&["type", "2030-02-30"]);
    assert_eq!(press("Up"), ["2029-12-26"]);
}

#[test]
fn an_item_is_edited_with_its_date() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%-d. %B %Y.\"\n");
    let mut prepared = planner(&session);
    add_text(&mut prepared, "every weekday from 2030-01-01 9:30 standup");
    let ana = add_text(&mut prepared, "2030-01-07 14:00 call to CET");
    prepared.set_details(ana, "About the invoice");
    drop(prepared);
    let press = |key: &str| {
        session.rn(&["press", key]);
        of_day(shown(&session))
    };
    let edited = || listed(&session)[0].clone();
    session.rn(&["open", "calendar", "2030-01-07"]);
    press("Return");
    press("Down");
    press("Return");
    let text = "call to CET / About the invoice";
    assert_eq!(edited()[1..], ["7. January 2030. 14:00", text]);
    assert_eq!(status(&session), "Mon 7 Jan 2030 14:00");
    // The footer says how a date is read; one that is none changes nothing.
    press("ctrl+d");
    session.rn(&["type", "2030-02-30"]);
    assert_eq!(status(&session), "Not a date or time");
    let standup = "standup|every weekday|09:30";
    let before = "call to CET|About the invoice|*14:00";
    assert_eq!(press("Escape"), ["7. January 2030.", standup, before]);
    assert_eq!(status(&session), "Not a date or time: 2030-02-30");
    press("Return");
    press("ctrl+d");
    session.rn(&["type", "8. January 2030. 3pm"]);
    assert_eq!(status(&session), "Tue 8 Jan 2030 15:00");
    // Return goes on to the text.
    press("Return");
    session.rn(&["type", "call Ana\nAbout the invoice"]);
    let after = "call Ana|About the invoice|*15:00";
    assert_eq!(press("Escape"), ["8. January 2030.", standup, after]);
    // Without a time it is a note.
    press("Return");
    press("ctrl+d");
    session.rn(&["type", "8 jan 2030"]);
    let note = "call Ana|About the invoice|*";
    assert_eq!(press("Escape")[2], note);

    // A repeat is edited on the day it was opened on.
    press("Up");
    press("Return");
    let when = "every weekday from 1. January 2030. 09:30";
    assert_eq!(edited()[1], when);
    press("ctrl+d");
    session.rn(&["type", &when.replace("09:30", "9:45")]);
    let saved = "standup|every weekday|*09:45";
    assert_eq!(press("Escape")[..2], ["8. January 2030.", saved]);

    // Without any text it stays as it was.
    press("Return");
    session.rn(&["type", ""]);
    assert_eq!(press("Escape")[1], saved);
    quit(&session);
    let items = planner(&session);
    let lines: Vec<String> = items.items().iter().map(|i| i.draft().line()).collect();
    let expected = [
        "every weekday from 2030-01-01 09:45 standup",
        "2030-01-08 call Ana",
    ];
    assert_eq!(lines, expected);
}

#[test]
fn adding_works_in_a_narrow_window_and_is_refused_without_a_store() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    let config = "[footer]\ndate_format = \"%F\"\ntime_format = \"%H:%M\"\n";
    configure(
        &session,
        &format!("{config}[window]\nwidth = 420\nheight = 440\n"),
    );
    open_monday(&session);
    session.rn(&["type", "9:30 call Ana"]);
    // The month stays, with the time in place of the clock.
    assert_eq!(listed(&session), [["2030-01-07", "09:30", ""]]);
    assert!(session.rn(&["footer"]).0.contains("Add reminder"));
    // What the row would say, where there is none.
    session.rn(&["type", "every monday 9:30 call Ana"]);
    assert_eq!(listed(&session), [["every monday", "09:30", ""]]);
    session.rn(&["type", "2026-01-05 9:30 call Ana"]);
    assert_eq!(listed(&session)[0][0], "2026-01-05");
    assert!(session.rn(&["footer"]).0.contains("Add past reminder"));
    session.rn(&["type", ""]);
    session.rn(&["press", "Left"]);
    session.rn(&["type", "2030-01-07 9:30 call Ana"]);
    session.rn(&["press", "Return"]);
    session.rn(&["press", "Return"]);
    assert_eq!(shown(&session), ["2030-01-07", "call Ana||*09:30"]);
    quit(&session);

    std::fs::write(
        session.path("data/rn/planner.db"),
        "not a database, but text",
    )
    .unwrap();
    session.rn(&["open", "calendar", "2030-01-07"]);
    session.rn(&["press", "Return"]);
    assert!(status(&session).starts_with("No planner: "));
    session.rn(&["type", "buy milk"]);
    session.rn(&["press", "Return"]);
    assert!(
        status(&session).starts_with("Not saved: "),
        "{}",
        status(&session)
    );
    // Still typed.
    assert!(session.rn(&["footer"]).0.contains("Add note"));
}

#[test]
fn items_are_ticked_off_and_deleted_in_the_list() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    add_text(&mut prepared, "every weekday from 2030-01-01 9:30 standup");
    add_text(&mut prepared, "2030-01-07 14:00 call Ana");
    add_text(&mut prepared, "2030-01-07 buy milk");
    drop(prepared);
    let rows = || -> Vec<String> { unedited_rows(&session) };
    let press = |key: &str| {
        session.rn(&["press", key]);
        // The actions are no items.
        let mut rows = rows();
        if key == "alt+Return" {
            return rows;
        }
        leave_out_day(&mut rows);
        of_day(rows)
    };
    session.rn(&["open", "calendar", "2030-01-07"]);
    press("Return");
    // Alt+Return lists what can be done, with the keys for it.
    let actions = [
        "Edit||↵",
        "Done||Space",
        "Delete this day||Del",
        "Delete every repeat||Ctrl+Del",
    ];
    assert_eq!(press("alt+Return"), actions);
    assert_eq!(press("space")[1], "standup|every weekday|*09:30");
    assert_eq!(press("alt+Return")[1], "Not done||Space");
    press("Escape");

    // Deleting asks, and Return alone does not do it.
    press("Down");
    let asked = press("Delete");
    assert_eq!(asked, ["Are you sure?|call Ana|", "Cancel||*", "Delete||"]);
    assert_eq!(press("Return")[2], "call Ana||*14:00");
    press("Delete");
    press("Right");
    let left = press("Return");
    assert_eq!(left[1..], ["standup|every weekday|09:30", "buy milk||*"]);
    press("space");

    // Of a repeat one day goes, or with Ctrl every one.
    press("Up");
    let asked = press("Delete");
    assert_eq!(asked[0], "Are you sure?|standup, only on Mon 7 Jan|");
    press("Right");
    assert_eq!(press("Return")[1..], ["buy milk||*"]);
    assert_eq!(press("Right")[1..], ["standup|every weekday|*09:30"]);
    let asked = press("ctrl+Delete");
    assert_eq!(asked[0], "Are you sure?|standup, every weekday|");
    press("Right");
    assert_eq!(press("Return").len(), 1);
    // The list, now empty, still has the keys.
    assert_eq!(press("Left")[1..], ["buy milk||*"]);

    quit(&session);
    let left = planner(&session);
    let [milk] = left.items() else {
        panic!("{:?}", left.items());
    };
    assert!(milk.title == "buy milk" && milk.is_done(milk.day));
}

#[test]
fn a_reminder_is_snoozed_from_its_actions() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    // Shown when it was due.
    let (id, at) = add(&mut prepared, "call", -120);
    prepared.shown(prepared.due(rn::clipboard::now())[0]);
    drop(prepared);
    let day = at.date().to_string();
    session.rn(&["open", "calendar", &day]);
    session.rn(&["press", "Return"]);
    session.rn(&["press", "alt+Return"]);
    let actions = session.wait_titles("the actions", |rows| rows.len() == 5);
    assert_eq!(actions[2..4], ["Snooze 10 minutes", "Snooze 1 hour"]);
    for key in ["Down", "Down", "Down", "Return"] {
        session.rn(&["press", key]);
    }
    let rows = wait_rows(&session, |rows| rows.len() == 2);
    assert!(rows[1].starts_with("call|snoozed until "), "{rows:?}");
    quit(&session);
    let planner = planner(&session);
    let left = planner.get(id).unwrap().snoozed_until.unwrap() - rn::clipboard::now();
    assert!((3580..=3600).contains(&left), "{left}");
}

#[test]
fn details_are_stored_whichever_way_they_close() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    let ana = add_text(&mut prepared, "2030-01-07 14:00 call Ana");
    add_text(&mut prepared, "2030-01-07 buy milk");
    prepared.set_details(ana, "Invoice");
    drop(prepared);
    let rows = || -> Vec<String> { unedited_rows(&session) };
    let run = |command: &str, text: &str| {
        session.rn(&[command, text]);
        rows()
    };
    let open = || {
        run("open", "calendar");
        run("type", "2030-01-07");
        run("press", "Return")
    };
    open();
    let editing = run("press", "Return");
    assert_eq!(editing, ["2030-01-07|2030-01-07 14:00|call Ana / Invoice"]);
    assert!(session.rn(&["footer"]).0.contains("\tSave Esc"));
    // Keys that do something in the list are only text here.
    for key in ["space", "Delete", "Down", "BackSpace", "Return"] {
        assert_eq!(run("press", key).len(), 1, "{key}");
    }
    let bring = run("type", "call Ana\nBring:\n- the invoice\n");
    assert!(bring[0].ends_with("|call Ana / Bring: / - the invoice"));
    let saved = run("press", "Escape");
    assert_eq!(
        saved[1..],
        [
            "call Ana|Bring: / • the invoice|*2030-01-07 14:00",
            "buy milk||2030-01-07"
        ]
    );
    assert!(saved[0].ends_with('|'), "{saved:?}");
    // Back in the list, whose keys work again; the panel opens them too.
    run("press", "Down");
    assert_eq!(run("press", "alt+Return")[0], "Edit||↵");
    run("press", "Return");
    run("type", "buy milk\nTwo bottles");
    assert_eq!(
        run("press", "ctrl+Return")[2],
        "buy milk|Two bottles|*2030-01-07"
    );

    // Hiding the window stores them, and so does the end of the daemon.
    run("press", "Return");
    run("type", "buy milk\nThree");
    session.rn(&["toggle"]);
    assert!(rows().is_empty());
    assert_eq!(open()[2], "buy milk|Three|2030-01-07");
    run("press", "Return");
    run("type", "call Ana\nFour\n\n");
    quit(&session);
    let planner = planner(&session);
    let details = planner.items().iter().map(|i| planner.texts().of(i));
    let details: Vec<String> = details.map(Result::unwrap).collect();
    assert_eq!(details, ["Four", "Three"]);
}

#[test]
fn details_typed_while_the_store_is_in_use_are_there_after_quitting() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    let id = add_text(&mut prepared, "2030-01-07 trip");
    drop(prepared);
    session.rn(&["open", "calendar", "2030-01-07"]);
    session.rn(&["press", "Return"]);
    session.rn(&["press", "Return"]);
    session.rn(&["type", "trip\nPack the tent"]);
    let other = rusqlite::Connection::open(session.path("data/rn/planner.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    quit(&session);
    session.rn(&["open", "reminders", ""]);
    let rows = wait_rows(&session, |rows| rows.len() == 1);
    assert!(rows[0].contains("Pack the tent"), "{rows:?}");
    other.execute_batch("ROLLBACK").unwrap();
    quit(&session);
    let left = session.path("data/rn/planner-unsaved.db");
    assert!(!left.exists());
    assert_eq!(details(&planner(&session), id), "Pack the tent");
}

#[test]
fn reminders_to_come_are_listed_found_and_added() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    let day = 24 * 3600;
    let (ana, at) = add(&mut prepared, "call Ana", -2 * day);
    add(&mut prepared, "older", -9 * day);
    add(&mut prepared, "send invoice", 2 * day);
    let (rent, _) = add(&mut prepared, "pay rent", 3 * day);
    prepared.set_details(rent, "To the new account");
    for due in prepared.due(rn::clipboard::now()) {
        prepared.shown(due);
    }
    drop(prepared);
    // Without a daemon too.
    let (found, _) = session.rn(&["query", "reminders"]);
    let lines: Vec<&str> = found.lines().collect();
    assert_eq!(lines.len(), 3, "{found}");
    assert!(lines[0].contains("call Ana") && lines[0].contains("Overdue"));
    let (found, _) = session.rn(&["query", "--json", "root", "rem:account"]);
    assert!(found.contains("\"pay rent\"") && !found.contains("invoice"));

    session.rn(&["open", "root", ""]);
    session.rn(&["type", "rem:"]);
    let all = ["call Ana", "send invoice", "pay rent"];
    session.wait_titles("what is to come", |rows| rows == all);
    let headings = session.rn(&["mem"]).0;
    assert!(headings.contains("Overdue") && headings.contains("To come"));
    let titles = |command: &str, text: &str| -> Vec<String> {
        session.rn(&[command, text]);
        listed(&session).iter().map(|row| row[0].clone()).collect()
    };
    assert_eq!(titles("type", "account"), ["pay rent"]);
    // A space is text here, not a tick.
    assert_eq!(titles("press", "space"), ["pay rent"]);
    assert_eq!(titles("type", "zebra"), [""; 0]);

    // With a time it is something to add, and not before it has a title.
    let day = (Local::now() + TimeDelta::days(1)).date_naive();
    session.rn(&["type", &format!("{day} 9:00")]);
    session.rn(&["press", "Return"]);
    assert_eq!(listed(&session)[0][1], "Type what it is");
    session.rn(&["type", &format!("{day} 9:00 dentist")]);
    let typed = &listed(&session)[0];
    assert_eq!((typed[0].as_str(), typed[2].as_str()), ("dentist", "*Add"));
    let all = ["call Ana", "dentist", "send invoice", "pay rent"];
    assert_eq!(titles("press", "Return"), all);
    assert!(status(&session).starts_with("Added: "));
    assert_eq!(listed(&session)[1][2], "Tomorrow 09:00");

    // Return opens the day, with the item selected.
    session.rn(&["press", "Return"]);
    let rows = shown(&session);
    assert_eq!(rows[0], at.date().to_string());
    assert!(rows[1].starts_with("call Ana|") && rows[1].contains('*'));

    // What is ticked off goes, and the next one is selected.
    session.rn(&["open", "reminders", ""]);
    assert_eq!(titles("press", "space"), all[1..]);
    assert!(listed(&session)[0][2].starts_with('*'));
    session.rn(&["press", "Down"]);
    assert_eq!(titles("press", "Delete")[0], "Are you sure?");
    session.rn(&["press", "Right"]);
    assert_eq!(titles("press", "Return"), ["dentist", "pay rent"]);
    assert!(listed(&session)[1][2].starts_with('*'));
    let actions = ["Open day", "Edit", "Done", "Delete"];
    assert_eq!(titles("press", "alt+Return"), actions);
    session.rn(&["press", "Tab"]);
    assert!(listed(&session)[0][2].ends_with("To the new account"));
    quit(&session);
    let planner = planner(&session);
    let now = rn::clipboard::now();
    assert!(planner.get(ana).unwrap().is_done(at.date()) && planner.due(now).is_empty());
    assert_eq!(planner.items().len(), 4);
}

#[test]
fn a_search_that_fails_says_so() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    add_text(&mut prepared, "buy milk");
    drop(prepared);
    let store = rusqlite::Connection::open(session.path("data/rn/planner.db")).unwrap();
    store.execute_batch("DROP TABLE words").unwrap();
    drop(store);
    for view in ["calendar", "reminders"] {
        session.rn(&["open", view, ""]);
        session.rn(&["press", "slash"]);
        session.rn(&["type", "milk"]);
        assert!(listed(&session).is_empty());
        let status = status(&session);
        assert!(status.starts_with("Cannot search: "), "{view}: {status}");
    }
}

#[test]
fn rows_of_the_last_view_are_gone_while_the_next_searches() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    // Enough that a search takes a while.
    for i in 0..2000 {
        add_text(&mut prepared, &format!("2030-01-08 buy milk {i}"));
    }
    drop(prepared);
    for (view, text) in [
        ("reminders", "zebra"),
        ("calendar", "/zebra"),
        ("files", "zebra"),
    ] {
        session.rn(&["open", "emoji", "smile"]);
        assert!(listed(&session).len() > 1);
        session.rn(&["open", view, text]);
        assert_eq!(session.rows().len(), 0, "{view}");
        session.rn(&["press", "Down"]);
        session.rn(&["press", "alt+Return"]);
        assert_eq!(listed(&session).len(), 0, "{view}");
        // The rows of its own last query stay.
        if view != "files" {
            session.rn(&["type", "milk"]);
            assert!(listed(&session).len() > 1, "{view}");
            session.rn(&["type", "zebra"]);
            assert_eq!(listed(&session).len(), 0, "{view}");
        }
    }
    let slow = "#!/bin/sh\n# @mode live\nsleep 0.5\necho found\n";
    common::add_script(&session, "slow", slow);
    session.rn(&["press", "Escape"]);
    session.rn(&["open", "root", "a"]);
    session.rn(&["run", "slow"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "alt+Return"]);
    assert_eq!(session.rows().len(), 0);
    session.wait_titles("the script's row", |rows| rows == ["found"]);
}

#[test]
fn a_search_typed_before_the_planner_is_read_finds_its_items() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    for i in 0..2000 {
        add_text(&mut prepared, &format!("2030-01-08 buy milk {i}"));
    }
    drop(prepared);
    for (view, text) in [("calendar", "/milk 7"), ("reminders", "milk 7")] {
        // The first command starts the daemon.
        session.rn(&["open", view, text]);
        session.wait_titles(view, |rows| rows.len() > 1);
        quit(&session);
    }
}

#[test]
fn a_query_lists_no_more_than_its_limit() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    for (title, days) in [("second", 2), ("first", 1), ("third", 3)] {
        add(&mut prepared, title, days * 24 * 3600);
    }
    drop(prepared);
    let (found, _) = session.rn(&["query", "--limit", "2", "reminders"]);
    let lines: Vec<&str> = found.lines().collect();
    assert!(lines.len() == 2 && lines[0].contains("first") && lines[1].contains("second"));
}

/// The date below the month, if that is shown.
fn calendar_date(session: &Session) -> Option<String> {
    let rows = listed(session);
    let first = rows.first()?[0].clone();
    first.parse::<chrono::NaiveDate>().is_ok().then_some(first)
}

#[test]
fn a_slash_searches_every_item() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    let mut prepared = planner(&session);
    let old = add_text(&mut prepared, "2020-03-02 old invoice");
    prepared.set_done(old, "2020-03-02".parse().unwrap(), true);
    let ana = add_text(&mut prepared, "2030-01-07 14:00 call Ana");
    prepared.set_details(ana, "Bring:\n- the **invoice**");
    add_text(&mut prepared, "2030-01-08 buy milk");
    drop(prepared);
    let rows = || -> Vec<String> { unedited_rows(&session) };
    let run = |command: &str, text: &str| {
        session.rn(&[command, text]);
        rows()
    };
    session.rn(&["open", "calendar", ""]);
    // Alone it lists all by when they are due, then what is past.
    let all = [
        "call Ana|Bring: / • the invoice|*2030-01-07 14:00",
        "buy milk||2030-01-08",
        "old invoice||2020-03-02",
    ];
    assert_eq!(run("press", "slash"), all);
    assert!(session.rn(&["footer"]).0.contains("Month Esc"));
    // Titles come before texts.
    let found = [
        "old invoice||*2020-03-02",
        "call Ana|• the invoice|2030-01-07 14:00",
    ];
    assert_eq!(run("type", "invoice"), found);
    run("press", "Down");
    assert!(session.rn(&["footer"]).0.contains("Open ↵"));
    // Back from an item, the search is as it was.
    let open = run("press", "Return");
    let text = "call Ana / Bring: / - the **invoice**";
    assert_eq!(open, [format!("2030-01-07|2030-01-07 14:00|{text}")]);
    run("type", "call Ana\nThe invoice, twice");
    let edited = "call Ana|The invoice, twice|*2030-01-07 14:00";
    assert_eq!(run("press", "Escape")[1], edited);
    // Its actions are at hand, and the list follows them.
    run("press", "alt+Return");
    run("press", "Delete");
    run("press", "Right");
    assert_eq!(run("press", "Return"), ["old invoice||*2020-03-02"]);
    assert_eq!(run("type", "zebra"), [""; 0]);
    // Without a text it lists all again; one key more, and the month is back.
    assert_eq!(run("type", "").len(), 2);
    let month = calendar_date(&session);
    assert_eq!(month, None);
    run("press", "BackSpace");
    assert!(calendar_date(&session).is_some());
    // Escape does that too, whatever is typed, and does not hide the window.
    run("press", "slash");
    run("type", "invoice");
    run("press", "Escape");
    assert!(calendar_date(&session).is_some());
    // The key searches from the day's list, and opening the calendar ends it.
    run("press", "Tab");
    run("press", "slash");
    assert_eq!(calendar_date(&session), None);
    session.rn(&["open", "calendar", ""]);
    assert!(calendar_date(&session).is_some());
    session.rn(&["open", "calendar", "/invoice"]);
    assert_eq!(rows(), ["old invoice||*2020-03-02"]);
    // In a text it is a letter.
    session.rn(&["open", "calendar", ""]);
    run("type", "call Ana 24/7");
    assert_eq!(listed(&session)[1][0], "call Ana 24/7");
    quit(&session);
    assert_eq!(planner(&session).items().len(), 2);
}

#[test]
fn details_are_edited_as_markdown() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    let id = add_text(&mut prepared, "2030-01-07 trip");
    drop(prepared);
    session.rn(&["open", "calendar", "2030-01-07"]);
    session.rn(&["press", "Return"]);
    session.rn(&["press", "Return"]);
    // The text, its lines joined by ` / `.
    let run = |command: &str, text: &str| {
        let text = match command {
            "type" => format!("trip\n{text}"),
            _ => text.into(),
        };
        session.rn(&[command, &text]);
        let text = listed(&session)[0][2].clone();
        text.strip_prefix("trip / ").unwrap_or(&text).to_string()
    };
    // Not in the title, which is no Markdown.
    assert_eq!(run("press", "ctrl+b"), "trip");
    for (key, text) in [
        ("ctrl+b", "a****"),
        ("ctrl+b", "a"),
        ("ctrl+i", "a**"),
        ("ctrl+e", "a*``*"),
    ] {
        if key == "ctrl+b" && text == "a****" {
            run("type", "a");
        }
        assert_eq!(run("press", key), text, "{key}");
    }
    run("type", "x");
    assert_eq!(run("press", "ctrl+shift+x"), "x~~~~");
    run("type", "Bring:\npassport");
    assert_eq!(run("press", "ctrl+t"), "Bring: / - [ ] passport");
    assert_eq!(run("press", "Return"), "Bring: / - [ ] passport / - [ ]");
    assert_eq!(run("press", "Tab"), "Bring: / - [ ] passport /   - [ ]");
    session.rn(&["press", "shift+ISO_Left_Tab"]);
    // An empty one ends the list.
    assert_eq!(run("press", "Return"), "Bring: / - [ ] passport");
    run("type", "- [ ] **passport**, žuti\n- [ ] keys");
    let ticked = "- [ ] **passport**, žuti / - [x] keys";
    assert_eq!(run("press", "ctrl+t"), ticked);
    // Without its markup beside the day.
    session.rn(&["press", "Escape"]);
    assert_eq!(shown(&session)[1], "trip|☐ passport, žuti / ☑ keys|*");
    quit(&session);
    let details = details(&planner(&session), id);
    assert_eq!(details, ticked.replace(" / ", "\n"));
}

#[test]
fn a_text_is_found_in_an_open_item() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let mut prepared = planner(&session);
    let id = add_text(&mut prepared, "2030-01-07 trip");
    let mut lines: Vec<String> = (0..300).map(|i| format!("line {i}")).collect();
    for (at, text) in [(20, "Žurka 1"), (150, "moja žurka 2"), (290, "ZURKA 3")] {
        lines[at] = text.into();
    }
    prepared.set_details(id, &lines.join("\n"));
    drop(prepared);
    session.rn(&["open", "calendar", "2030-01-07"]);
    session.rn(&["press", "Return"]);
    session.rn(&["press", "Return"]);
    let run = |command: &str, text: &str| {
        session.rn(&[command, text]);
        listed(&session)[0][1].clone()
    };
    let footer = || session.rn(&["footer"]).0;
    assert!(footer().contains("Save Esc"));
    assert!(!run("press", "ctrl+f").starts_with("found"));
    assert!(footer().contains("Next ↵") && footer().contains("Back Esc"));
    assert_eq!(run("type", "zurka"), "found 1/3");
    assert_eq!(run("press", "Return"), "found 2/3");
    assert_eq!(run("press", "Down"), "found 3/3");
    // Round, both ways.
    assert_eq!(run("press", "Return"), "found 1/3");
    assert_eq!(run("press", "shift+Return"), "found 3/3");
    assert_eq!(run("press", "Up"), "found 2/3");
    // More letters stay at the place shown.
    assert_eq!(run("type", "žurka "), "found 2/3");
    assert_eq!(run("type", "zebra"), "found 0/0");
    assert_eq!(run("press", "Return"), "found 0/0");
    assert_eq!(run("type", "a 3"), "found 1/1");
    // Escape goes to it in the text, where it is selected, and then saves.
    assert!(!run("press", "Escape").starts_with("found"));
    assert!(footer().contains("Save Esc"));
    session.rn(&["press", "ctrl+b"]);
    session.rn(&["press", "Escape"]);
    assert!(!footer().contains("Save Esc"));
    quit(&session);
    lines[290] = "ZURK**A 3**".into();
    assert_eq!(details(&planner(&session), id), lines.join("\n"));
}

#[test]
fn a_new_note_is_kept_once_it_has_text() {
    let Some(session) = Session::try_start() else {
        return;
    };
    configure(&session, "[footer]\ndate_format = \"%F\"\n");
    open_monday(&session);
    let press = |key: &str| {
        session.rn(&["press", key]);
        shown(&session)
    };
    // Return on an empty day writes one. Left empty, it was none.
    press("Return");
    assert_eq!(listed(&session)[0][1..], ["2030-01-07", ""]);
    assert_eq!(press("Escape"), ["2030-01-07"]);
    press("Return");
    session.rn(&["type", "\ntrip\n- [ ] tent"]);
    assert_eq!(press("Escape")[1..], ["trip|☐ tent|*"]);
    // Alt+N does on any day, and in its list.
    press("alt+n");
    session.rn(&["type", "call Ana"]);
    press("ctrl+d");
    session.rn(&["type", "9am"]);
    assert_eq!(press("Escape")[1..], ["call Ana||*09:00", "trip|☐ tent|"]);
    press("BackSpace");
    press("alt+n");
    session.rn(&["type", "left by hiding"]);
    session.rn(&["toggle"]);
    quit(&session);
    let planner = planner(&session);
    let lines: Vec<String> = planner.items().iter().map(|i| i.draft().line()).collect();
    let expected = [
        "2030-01-07 trip",
        "2030-01-07 09:00 call Ana",
        "2030-01-07 left by hiding",
    ];
    assert_eq!(lines, expected);
}

/// A repeat that was due is listed on its next day.
#[test]
fn the_next_day_of_a_repeat_is_not_the_one_selected() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_notify_send(&mut session);
    let mut prepared = planner(&session);
    let (stretch, at) = add(&mut prepared, "Stretch", 3);
    let draft = Draft {
        repeat: Repeat::from_rule("FREQ=DAILY", at.date()),
        ..prepared.get(stretch).unwrap().draft()
    };
    prepared.edit(stretch, draft, 0);
    let (later, _) = add(&mut prepared, "Later", 2 * 3600);
    drop(prepared);
    session.rn(&["open", "reminders", ""]);
    session.wait_titles("both", |rows| rows == ["Stretch", "Later"]);
    notified(&session, 1);
    session.wait_titles("the next day", |rows| rows == ["Later", "Stretch"]);
    let selected = |session: &Session| {
        let rows = listed(session);
        rows.iter().position(|row| row[2].starts_with('*'))
    };
    assert_eq!(selected(&session), None);
    session.rn(&["press", "space"]);
    session.rn(&["press", "Delete"]);
    assert_eq!(listed(&session).len(), 2);
    // Ticked off by the user, the next one is selected.
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Up"]);
    session.rn(&["press", "space"]);
    session.wait_titles("what is left", |rows| rows == ["Stretch"]);
    assert_eq!(selected(&session), Some(0));
    quit(&session);
    let planner = planner(&session);
    let stretch = planner.get(stretch).unwrap();
    let next = at.date().succ_opt().unwrap();
    assert!(!stretch.is_done(at.date()) && !stretch.is_done(next));
    let later = planner.get(later).unwrap();
    assert!(later.is_done(later.day));
}
