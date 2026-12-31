use super::*;
use chrono::{DateTime, Local, TimeZone};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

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

/// A folder of its own, removed with it.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rn-planner-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn open(&self) -> Result<Planner, String> {
        Planner::open(&self.0, async_channel::unbounded().0)
    }

    /// The titles in `planner.db` itself.
    fn stored(&self) -> Vec<String> {
        let conn = rusqlite::Connection::open(self.0.join("planner.db")).unwrap();
        let mut query = conn.prepare("SELECT title FROM items ORDER BY id").unwrap();
        let titles = query.query_map([], |row| row.get(0)).unwrap();
        titles.map(Result::unwrap).collect()
    }

    fn sql(&self, sql: &str) {
        let conn = rusqlite::Connection::open(self.0.join("planner.db")).unwrap();
        conn.execute_batch(sql).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every item with its details, wherever they are.
fn whole(items: &[Item], texts: &Texts) -> Vec<Item> {
    let whole = |item: &Item| Item {
        details: Some(texts.of(item).unwrap().into()),
        ..item.clone()
    };
    items.iter().map(whole).collect()
}

/// As a program that only reads them has them.
fn read(dir: &Dir) -> Vec<Item> {
    let (items, texts) = Planner::read(&dir.0).unwrap();
    whole(&items, &texts)
}

fn all(planner: &Planner) -> Vec<Item> {
    whole(planner.items(), planner.texts())
}

fn titles(items: Vec<&Item>) -> Vec<&str> {
    items.into_iter().map(|item| item.title.as_str()).collect()
}

#[test]
fn items_are_kept_between_runs() {
    let dir = Dir::new();
    assert!(Planner::read(&dir.0).unwrap().0.is_empty());
    let mut planner = dir.open().unwrap();
    let call = planner.add(draft("friday 14:00 call"), 5);
    let milk = planner.add(draft("buy milk"), 6);
    let rent = planner.add(draft("every month from 2027-01-31 9am rent"), 7);
    let gone = planner.add(draft("gone"), 8);
    planner.set_details(call, "Ask about\nthe invoice");
    planner.set_done(milk, day("2026-12-30"), true);
    planner.set_done(rent, day("2027-02-28"), true);
    planner.skip(rent, day("2027-03-31"));
    planner.edit(call, draft("friday 15:00 call Ana"), 9);
    planner.delete(gone);
    let items = all(&planner);
    drop(planner);
    assert_eq!(read(&dir), items);

    let planner = dir.open().unwrap();
    assert_eq!(all(&planner), items);
    let call = planner.get(call).unwrap();
    assert_eq!(call.draft().line(), "2027-01-01 15:00 call Ana");
    assert_eq!(planner.texts().of(call).unwrap(), "Ask about\nthe invoice");
    assert_eq!(call.handled_until, 9);
    assert!(planner.get(milk).unwrap().is_done(day("2026-12-30")));
    let rent = planner.get(rent).unwrap();
    assert!(rent.is_done(day("2027-02-28")) && !rent.is_done(day("2027-01-31")));
    assert!(rent.falls_on(day("2027-04-30")) && !rent.falls_on(day("2027-03-31")));
    assert_eq!(planner.get(gone), None);
    let mode = |file: &str| {
        let meta = std::fs::metadata(dir.0.join(file)).unwrap();
        meta.permissions().mode() & 0o777
    };
    assert_eq!((mode("planner.db"), mode("planner.db-wal")), (0o600, 0o600));
}

#[test]
fn a_day_lists_its_reminders_by_time_then_its_notes() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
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
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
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

#[test]
fn only_a_change_of_what_an_item_says_is_an_edit() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    let id = planner.add(draft("9:30 call Ana"), 0);
    let day = planner.get(id).unwrap().day;
    Arc::make_mut(&mut planner.items)[0].edited_at = 5;
    planner.set_done(id, day, true);
    planner.set_done(id, day, false);
    planner.snooze(id, i64::MAX);
    planner.edit(id, planner.get(id).unwrap().draft(), 0);
    planner.set_details(id, "");
    drop(planner);
    let mut planner = dir.open().unwrap();
    assert_eq!(planner.get(id).unwrap().edited_at, 5);
    planner.set_details(id, "about the invoice");
    let edited = planner.get(id).unwrap().edited_at;
    assert!(edited > 5);
    drop(planner);
    assert_eq!(dir.open().unwrap().get(id).unwrap().edited_at, edited);
}

#[test]
fn a_store_that_cannot_be_used_is_an_error_and_left_alone() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    planner.add(draft("buy milk"), 0);
    drop(planner);
    dir.sql("PRAGMA user_version = 2");
    let newer = "planner.db is from a newer version of rn";
    assert_eq!(dir.open().err().unwrap(), newer);
    assert_eq!(Planner::read(&dir.0).err().unwrap(), newer);
    dir.sql("PRAGMA user_version = 1");
    assert_eq!(dir.open().unwrap().items().len(), 1);

    std::fs::write(dir.0.join("planner.db"), "no database, only text here").unwrap();
    assert!(dir.open().is_err());
    let text = std::fs::read(dir.0.join("planner.db")).unwrap();
    assert_eq!(text, b"no database, only text here");
}

#[test]
fn an_unreadable_item_stays_in_the_store() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    planner.add(draft("buy milk"), 0);
    let id = planner.add(draft("every week 9am later rule"), 0);
    drop(planner);
    dir.sql("UPDATE items SET rrule = 'FREQ=WEEKLY;INTERVAL=2' WHERE id = 2");
    let mut planner = dir.open().unwrap();
    assert_eq!(planner.items().len(), 1);
    // Its id is taken.
    assert_eq!(planner.add(draft("new"), 0), id + 1);
    drop(planner);
    dir.sql("UPDATE items SET rrule = 'FREQ=WEEKLY' WHERE id = 2");
    assert_eq!(dir.open().unwrap().items().len(), 3);
}

#[test]
fn a_change_that_is_not_stored_is_reported() {
    let dir = Dir::new();
    let (failed, failures) = async_channel::unbounded();
    let mut planner = Planner::open(&dir.0, failed).unwrap();
    dir.sql("DROP TABLE items");
    planner.add(draft("buy milk"), 0);
    drop(planner);
    assert!(failures.try_recv().unwrap().contains("items"));
}

#[test]
fn what_cannot_be_stored_at_once_is_stored_later() {
    let dir = Dir::new();
    let (failed, failures) = async_channel::unbounded();
    let mut planner = Planner::open(&dir.0, failed).unwrap();
    let gone = planner.add(draft("gone"), 0);
    let stored = |titles: &[&str]| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let found = dir.stored();
            if found == titles {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "{found:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    stored(&["gone"]);
    dir.sql(
        "CREATE TRIGGER no_new BEFORE INSERT ON items BEGIN SELECT RAISE(ABORT, 'full'); END;
         CREATE TRIGGER no_less BEFORE DELETE ON items BEGIN SELECT RAISE(ABORT, 'full'); END;",
    );
    let call = planner.add(draft("call"), 0);
    planner.edit(call, draft("call Ana"), 0);
    planner.delete(gone);
    assert_eq!(failures.recv_blocking().unwrap(), "full");
    stored(&["gone"]);
    dir.sql("DROP TRIGGER no_new; DROP TRIGGER no_less;");
    stored(&["call Ana"]);
    // Told of once.
    assert!(failures.try_recv().is_err());
}

#[test]
fn what_cannot_be_stored_is_there_the_next_time() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    let gone = planner.add(draft("gone"), 0);
    let rent = planner.add(draft("every month from 2027-01-31 9am rent"), 0);
    let kept = planner.add(draft("kept"), 0);
    assert_eq!(planner.close(), Ok(()));
    let (stored, unsaved) = (["gone", "rent", "kept"], dir.0.join("planner-unsaved.db"));
    assert_eq!(dir.stored(), stored);
    assert!(!unsaved.exists());

    // Another program has the file for long.
    let other = rusqlite::Connection::open(dir.0.join("planner.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut planner = dir.open().unwrap();
    planner.delete(gone);
    planner.set_done(rent, day("2027-02-28"), true);
    planner.set_details(rent, "To the new account");
    planner.set_details(kept, "old");
    let new = planner.add(draft("new"), 0);
    let items = all(&planner);
    assert_eq!(planner.close(), Ok(()));
    assert_eq!(dir.stored(), stored);
    assert_eq!(read(&dir), items);
    let mode = std::fs::metadata(&unsaved).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // It still does, and there is more to change.
    let mut planner = dir.open().unwrap();
    assert_eq!(all(&planner), items);
    planner.set_details(kept, "new");
    assert_eq!(planner.add(draft("newer"), 0), new + 1);
    let items = all(&planner);
    assert_eq!(planner.close(), Ok(()));
    other.execute_batch("ROLLBACK").unwrap();
    let planner = dir.open().unwrap();
    assert_eq!(all(&planner), items);
    assert_eq!(planner.close(), Ok(()));
    assert_eq!(dir.stored(), ["rent", "kept", "new", "newer"]);
    assert!(!unsaved.exists());
    assert_eq!(all(&dir.open().unwrap()), items);
}

#[test]
fn details_that_did_not_change_are_not_lost_with_what_did() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    let call = planner.add(draft("call"), 0);
    planner.set_details(call, "about the invoice");
    drop(planner);
    // Ticked off by a daemon that never read them, stored by the one after.
    let other = rusqlite::Connection::open(dir.0.join("planner.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut planner = dir.open().unwrap();
    planner.set_done(call, day("2026-12-30"), true);
    assert_eq!(planner.close(), Ok(()));
    other.execute_batch("ROLLBACK").unwrap();
    drop(dir.open().unwrap());
    let planner = dir.open().unwrap();
    let item = planner.get(call).unwrap();
    assert!(item.is_done(item.day));
    assert_eq!(planner.texts().of(item).unwrap(), "about the invoice");
}

#[test]
fn stored_details_are_found_by_how_their_words_start() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    let texts = [
        "Pozovi Žurku, đak-prvak",
        "- [ ] the **invoice** 24/7",
        "voice",
        "Čaj, MacBook",
        "Øresund, Cafe\u{301}ine, Phạm",
    ];
    for text in texts {
        let id = planner.add(draft("note"), 0);
        planner.set_details(id, text);
    }
    let found = |planner: &Planner, query: &str| -> Vec<i64> {
        let ranker = &mut crate::rank::Ranker::default();
        let found = search(planner.items(), planner.texts(), query, 0, ranker).unwrap();
        found.iter().map(|l| l.item.id).collect()
    };
    let finds = |planner: &Planner| {
        assert_eq!(found(planner, "zur"), [1]);
        assert_eq!(found(planner, "ŽURKU poz"), [1]);
        assert_eq!(found(planner, "dak"), [1]);
        assert_eq!(found(planner, "đak"), [1]);
        assert_eq!(found(planner, "voi"), [3]);
        assert_eq!(found(planner, "i"), [2]);
        assert_eq!(found(planner, "24/7"), [2]);
        assert_eq!(found(planner, "invoice zurku"), [0; 0]);
        assert_eq!(found(planner, "žurku"), [1]);
        assert_eq!(found(planner, "žaj"), [0; 0]);
        assert_eq!(found(planner, "ćaj"), [4]);
        assert_eq!(found(planner, "prvak-đak"), [1]);
        assert_eq!(found(planner, "macb"), [4]);
        assert_eq!(found(planner, "book"), [0; 0]);
        assert_eq!(found(planner, "øres"), [5]);
        assert_eq!(found(planner, "oresund"), [0; 0]);
        assert_eq!(found(planner, "cafeine"), [5]);
        assert_eq!(found(planner, "caféi"), [5]);
        assert_eq!(found(planner, "cafe\u{301}i"), [5]);
        assert_eq!(found(planner, "ine"), [0; 0]);
        assert_eq!(found(planner, "cafeine \u{301}"), [5]);
        assert_eq!(found(planner, "pham"), [5]);
        assert_eq!(found(planner, "phom"), [0; 0]);
        assert_eq!(found(planner, "\"invoice"), [2]);
        assert_eq!(found(planner, "\" *"), [0; 0]);
    };
    finds(&planner);
    drop(planner);
    // Now by the index.
    let mut planner = dir.open().unwrap();
    finds(&planner);
    // What changed here is found as it is now, stored or not.
    planner.set_details(3, "receipt");
    planner.delete(2);
    let changed = |planner: &Planner| {
        assert_eq!(found(planner, "voice"), [0; 0]);
        assert_eq!(found(planner, "invoice"), [0; 0]);
        assert_eq!(found(planner, "rec"), [3]);
    };
    changed(&planner);
    drop(planner);
    changed(&dir.open().unwrap());
}

#[test]
fn letters_are_the_same_here_and_in_the_index() {
    use unicode_normalization::UnicodeNormalization;
    let index = store::in_memory().unwrap();
    let mut find = index
        .prepare("SELECT count(*) FROM words WHERE words MATCH ?1")
        .unwrap();
    // Latin, Greek and Cyrillic ones, also with their accents apart.
    let letters = ('\u{c0}'..'\u{250}').chain('\u{370}'..'\u{530}');
    let letters = letters.chain('\u{1e00}'..'\u{1f00}');
    // SQLite's table is older than these.
    let known = |c: &char| c.is_alphabetic() && !"ǠǡͿԨԪԬԮ".contains(*c);
    for letter in letters.filter(known) {
        let apart: String = letter.nfd().collect();
        for text in [letter.to_string(), apart] {
            let plain: String = crate::rank::plain_letters(&text).into_iter().collect();
            index.execute("DELETE FROM items", []).unwrap();
            let item = "INSERT INTO items (title, details, day, done, handled_until)
                        VALUES ('', ?1, '', 0, 0)";
            index.execute(item, [&text]).unwrap();
            let found: i64 = find
                .query_row([format!("\"{plain}\"")], |row| row.get(0))
                .unwrap();
            assert_eq!(found, 1, "{text} as {plain}");
        }
    }
}

#[test]
fn items_are_read_without_their_details() {
    let conn = store::in_memory().unwrap();
    let plan = format!("EXPLAIN QUERY PLAN {}", store::LISTED);
    let plan: String = conn.query_row(&plan, [], |row| row.get("detail")).unwrap();
    assert_eq!(plan, "SCAN items USING COVERING INDEX items_listed");
}

#[test]
fn of_long_details_only_the_start_is_read() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    // The last letter within the limit is cut in two.
    let long = format!("a{}", "č".repeat(5000));
    let ids = [long.as_str(), "short", ""].map(|text| {
        let id = planner.add(draft("note"), 0);
        planner.set_details(id, text);
        id
    });
    drop(planner);
    let planner = dir.open().unwrap();
    let starts = ids.map(|id| planner.texts().start_of(planner.get(id).unwrap()));
    assert_eq!(starts[0], format!("a{}", "č".repeat(2047)));
    assert_eq!(starts[1..], ["short", ""]);
    planner.texts().release();
    assert_eq!(planner.texts().of(planner.get(ids[0]).unwrap()), Ok(long));
}

#[test]
fn what_can_be_kept_nowhere_is_an_error() {
    let dir = Dir::new();
    let mut planner = dir.open().unwrap();
    std::fs::create_dir(dir.0.join("planner-unsaved.db")).unwrap();
    dir.sql("DROP TABLE items");
    planner.add(draft("buy milk"), 0);
    assert!(planner.close().is_err());
}
