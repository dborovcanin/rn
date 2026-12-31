//! `planner.db`: the items, read once when the planner opens and written on
//! a thread of its own. A change that cannot be stored is reported, kept in
//! `planner-unsaved.db` and tried again, by the next daemon too, and a file
//! that cannot be used is reported: a reminder must not be lost in silence.

use super::{DayState, Item, Repeat};
use chrono::{NaiveDate, NaiveTime};
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use std::collections::BTreeMap;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

pub(super) const FILE: &str = "planner.db";
const VERSION: i64 = 1;

/// How long to wait for a file that another program writes to.
const BUSY: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 2000 });

/// `uid` and `rrule` are an iCalendar event's, for exchanging items with
/// other calendars. `day` and `time` are local, as is `occurrences.day`: the
/// day of a repeat that is done or left out. `words` finds an item by its
/// details, of which it has no copy, nor where in them a word is. It finds
/// letters by those without an accent, but does not know that of a đ.
/// `items_listed` has all that `load` reads: from the table it would have to
/// read past the details of every item.
const SCHEMA: &str = "
CREATE TABLE items (
    id INTEGER PRIMARY KEY,
    uid TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
    title TEXT NOT NULL,
    details TEXT NOT NULL,
    day TEXT NOT NULL,
    time TEXT,
    rrule TEXT,
    done INTEGER NOT NULL,
    handled_until INTEGER NOT NULL,
    snoozed_until INTEGER,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX items_listed ON items (
    id, title, day, time, rrule, done, handled_until, snoozed_until, updated_at
);
CREATE TABLE occurrences (
    item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
    day TEXT NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (item, day)
) WITHOUT ROWID;
CREATE VIRTUAL TABLE words USING fts5(
    details, content='', contentless_delete=1, detail=none, prefix='1 2',
    tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER words_added AFTER INSERT ON items BEGIN
    INSERT INTO words (rowid, details)
    VALUES (new.id, replace(replace(new.details, 'đ', 'd'), 'Đ', 'D'));
END;
CREATE TRIGGER words_changed AFTER UPDATE OF details ON items
WHEN new.details IS NOT old.details BEGIN
    UPDATE words SET details = replace(replace(new.details, 'đ', 'd'), 'Đ', 'D')
    WHERE rowid = new.id;
END;
CREATE TRIGGER words_deleted AFTER DELETE ON items BEGIN
    DELETE FROM words WHERE rowid = old.id;
END;
PRAGMA user_version = 1;
";

/// Beside the store, while there are changes that it does not have: a store
/// with the items as they are now, but for the details of those in `kept`,
/// which did not change, and those that are deleted.
const UNSAVED: &str = "planner-unsaved.db";
const UNSAVED_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS deleted (item INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS kept (item INTEGER PRIMARY KEY);
DELETE FROM items;
DELETE FROM deleted;
DELETE FROM kept;
";

pub(super) enum Change {
    /// The item as it is now, new or not.
    Save(Box<Item>),
    Delete(i64),
}

impl Change {
    fn item(&self) -> i64 {
        match self {
            Self::Save(item) => item.id,
            Self::Delete(id) => *id,
        }
    }
}

/// Opens the store in `dir`, creating it when there is none.
pub(super) fn open(dir: &Path) -> Result<Connection, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    create(&dir.join(FILE))
}

fn create(path: &Path) -> Result<Connection, String> {
    // SQLite gives its other files the permissions of this one.
    std::fs::File::options()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    let mut conn = Connection::open(path).map_err(|e| e.to_string())?;
    let version = prepare(&mut conn).map_err(|e| e.to_string())?;
    supported(version)?;
    Ok(conn)
}

/// The items in `dir`, read without changing anything; none without a store.
pub(super) fn read_only(dir: &Path) -> Result<Vec<Item>, String> {
    let path = dir.join(FILE);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let (mut items, _) = load(&open_read_only(&path)?)?;
    merge(&mut items, &unsaved(dir));
    Ok(items)
}

pub(super) fn open_read_only(path: &Path) -> Result<Connection, String> {
    let read = || {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(BUSY)?;
        let version = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok((version, conn))
    };
    let (version, conn) = read().map_err(|e: rusqlite::Error| e.to_string())?;
    supported(version)?;
    Ok(conn)
}

/// The changes that the store in `dir` does not have yet.
pub(super) fn unsaved(dir: &Path) -> Vec<Change> {
    let path = dir.join(UNSAVED);
    if !path.exists() {
        return Vec::new();
    }
    let read = || {
        let conn = open_read_only(&path)?;
        let deleted = || -> rusqlite::Result<Vec<Change>> {
            let mut query = conn.prepare("SELECT item FROM deleted")?;
            query
                .query_map([], |r| r.get(0).map(Change::Delete))?
                .collect()
        };
        let (mut items, _) = load(&conn)?;
        read_changed(&conn, &mut items).map_err(|e| e.to_string())?;
        let saved = items.into_iter().map(|item| Change::Save(Box::new(item)));
        let deleted = deleted().map_err(|e| e.to_string())?;
        Ok(saved.chain(deleted).collect())
    };
    read().unwrap_or_else(|error: String| {
        eprintln!("rn: planner: cannot read {}: {error}", path.display());
        Vec::new()
    })
}

/// Gives `items` of an unsaved store the details that it has for them.
fn read_changed(conn: &Connection, items: &mut [Item]) -> rusqlite::Result<()> {
    let mut query =
        conn.prepare("SELECT id, details FROM items WHERE id NOT IN (SELECT item FROM kept)")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let (id, details): (i64, String) = (row.get(0)?, row.get(1)?);
        if let Ok(i) = items.binary_search_by_key(&id, |item| item.id) {
            items[i].details = Some(details.into());
        }
    }
    Ok(())
}

/// Makes `changes` to `items`, which stay in the order of their ids.
pub(super) fn merge(items: &mut Vec<Item>, changes: &[Change]) {
    for change in changes {
        let at = items.binary_search_by_key(&change.item(), |item| item.id);
        match (change, at) {
            (Change::Save(item), Ok(i)) => items[i] = Item::clone(item),
            (Change::Save(item), Err(i)) => items.insert(i, Item::clone(item)),
            (Change::Delete(_), Ok(i)) => drop(items.remove(i)),
            (Change::Delete(_), Err(_)) => {}
        }
    }
}

/// Has the store at `path` hold all of `left`, and nothing else.
fn keep(path: &Path, left: &BTreeMap<i64, Change>) -> Result<(), String> {
    let mut conn = create(path)?;
    let mut write = || {
        let tx = conn.transaction()?;
        tx.execute_batch(UNSAVED_SCHEMA)?;
        for change in left.values() {
            match change {
                Change::Save(item) => {
                    store(&tx, change)?;
                    if item.details.is_none() {
                        tx.execute("INSERT INTO kept (item) VALUES (?1)", [item.id])?;
                    }
                }
                Change::Delete(id) => {
                    tx.execute("INSERT INTO deleted (item) VALUES (?1)", [id])?;
                }
            }
        }
        tx.commit()
    };
    write().map_err(|e: rusqlite::Error| e.to_string())
}

#[cfg(test)]
pub(super) fn in_memory() -> rusqlite::Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    prepare(&mut conn)?;
    Ok(conn)
}

/// The version of the store, once it has its tables. A later one is left as
/// it is.
fn prepare(conn: &mut Connection) -> rusqlite::Result<i64> {
    conn.busy_timeout(BUSY)?;
    let version = |conn: &Connection| conn.pragma_query_value(None, "user_version", |r| r.get(0));
    let found = version(conn)?;
    if found > VERSION {
        return Ok(found);
    }
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if found == 0 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.commit()?;
    }
    version(conn)
}

fn supported(version: i64) -> Result<(), String> {
    match version {
        VERSION => Ok(()),
        _ => Err("planner.db is from a newer version of rn".into()),
    }
}

pub(super) const LISTED: &str =
    "SELECT id, title, day, time, rrule, done, handled_until, snoozed_until, updated_at
     FROM items ORDER BY id";

/// Every item without its details, and the highest id there is. One that cannot
/// be read is left out, and in the store.
pub(super) fn load(conn: &Connection) -> Result<(Vec<Item>, i64), String> {
    let read = || -> rusqlite::Result<_> {
        let mut items = Vec::new();
        let mut last = 0;
        let mut query = conn.prepare(LISTED)?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            last = row.get(0)?;
            let (day, time, rule): (String, Option<String>, Option<String>) =
                (row.get(2)?, row.get(3)?, row.get(4)?);
            let when = || -> Option<(NaiveDate, Option<NaiveTime>, Option<Repeat>)> {
                let day = day.parse().ok()?;
                let time = match &time {
                    Some(time) => Some(time.parse().ok()?),
                    None => None,
                };
                let repeat = match &rule {
                    Some(rule) => Some(Repeat::from_rule(rule, day)?),
                    None => None,
                };
                Some((day, time, repeat))
            };
            let Some((day, time, repeat)) = when() else {
                eprintln!("rn: planner: cannot read when item {last} is: {day} {time:?} {rule:?}");
                continue;
            };
            items.push(Item {
                id: last,
                title: row.get(1)?,
                details: None,
                day,
                time,
                repeat,
                done: row.get(5)?,
                handled_until: row.get(6)?,
                snoozed_until: row.get(7)?,
                days: Default::default(),
                edited_at: row.get(8)?,
            });
        }
        let mut query = conn.prepare("SELECT item, day, state FROM occurrences")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let (item, day, state): (i64, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
            if let Ok(i) = items.binary_search_by_key(&item, |item| item.id)
                && let (Ok(day), Some(state)) = (day.parse(), DayState::read(&state))
            {
                items[i].days.insert(day, state);
            }
        }
        Ok((items, last))
    };
    read().map_err(|e| e.to_string())
}

/// In a transaction, which `tx` is.
fn store(tx: &Connection, change: &Change) -> rusqlite::Result<()> {
    let item = match change {
        Change::Save(item) => item,
        Change::Delete(id) => {
            return tx
                .execute("DELETE FROM items WHERE id = ?1", [id])
                .map(drop);
        }
    };
    tx.execute(
        "INSERT INTO items (id, title, details, day, time, rrule, done, handled_until, snoozed_until,
             updated_at)
         VALUES (?1, ?2, coalesce(?3, ''), ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (id) DO UPDATE SET title = ?2, details = coalesce(?3, details),
             day = ?4, time = ?5, rrule = ?6, done = ?7, handled_until = ?8, snoozed_until = ?9, updated_at = ?10",
        params![
            item.id,
            item.title,
            item.details.as_deref(),
            item.day.to_string(),
            item.time.map(|time| time.format("%H:%M:%S").to_string()),
            item.repeat.map(|repeat| repeat.rule(item.day)),
            item.done,
            item.handled_until,
            item.snoozed_until,
            item.edited_at,
        ],
    )?;
    tx.execute("DELETE FROM occurrences WHERE item = ?1", [item.id])?;
    for (day, state) in &item.days {
        tx.execute(
            "INSERT INTO occurrences (item, day, state) VALUES (?1, ?2, ?3)",
            params![item.id, day.to_string(), state.name()],
        )?;
    }
    Ok(())
}

/// How long after a failure all that is left is tried again. It doubles each
/// time, up to the longest.
const RETRY: Duration = Duration::from_millis(500);
const LONGEST_RETRY: Duration = Duration::from_secs(60);
/// How long the last try waits for a file in use: `rn quit` waits for it.
const LAST_WAIT: Duration = Duration::from_millis(300);

/// Stores what an earlier daemon has `left`, then changes as they come. Those
/// that fail are kept, the last one of each item, also at `unsaved`, and tried
/// again; `failed` gets the reason when the first one does. The error is for
/// changes that are nowhere in the end.
fn write(
    conn: &mut Connection,
    mut left: BTreeMap<i64, Change>,
    unsaved: &Path,
    changes: &mpsc::Receiver<Change>,
    failed: &async_channel::Sender<String>,
) -> Result<(), String> {
    let (mut wait, mut told, mut kept) = (Duration::ZERO, false, !left.is_empty());
    loop {
        let next = match left.is_empty() {
            true => changes.recv().map_err(|_| RecvTimeoutError::Disconnected),
            false => changes.recv_timeout(wait),
        };
        let ends = matches!(next, Err(RecvTimeoutError::Disconnected));
        if ends {
            let _ = conn.busy_timeout(LAST_WAIT);
        }
        for change in next.into_iter().chain(changes.try_iter()) {
            left.insert(change.item(), change);
        }
        let mut error = None;
        // One that is wrong in itself must not keep back the others, but each
        // would wait as long for a file in use.
        let mut store = |change: &Change| {
            let tx = conn.transaction()?;
            store(&tx, change)?;
            tx.commit()
        };
        left.retain(|_, change| match &error {
            Some(error) if is_busy(error) => true,
            _ => match store(change) {
                Ok(()) => false,
                Err(found) => {
                    error = Some(found);
                    true
                }
            },
        });
        let mut lost = None;
        if let Some(error) = error {
            eprintln!("rn: planner: {} changes not stored: {error}", left.len());
            match keep(unsaved, &left) {
                Ok(()) => kept = true,
                Err(error) => lost = Some(error),
            }
            wait = (wait * 2).clamp(RETRY, LONGEST_RETRY);
            if !std::mem::replace(&mut told, true) {
                let _ = failed.try_send(error.to_string());
            }
        } else {
            (wait, told) = (Duration::ZERO, false);
            if std::mem::take(&mut kept) {
                let _ = std::fs::remove_file(unsaved);
            }
        }
        if ends {
            return lost.map_or(Ok(()), Err);
        }
    }
}

fn is_busy(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}

/// Stores changes on a thread of its own; dropping it waits for the last.
pub(super) struct Writer {
    changes: Option<mpsc::Sender<Change>>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Writer {
    /// For the store in `dir`, with the changes it does not have yet. `failed`
    /// gets the reason when changes cannot be stored for now.
    pub(super) fn start(
        mut conn: Connection,
        dir: &Path,
        left: Vec<Change>,
        failed: async_channel::Sender<String>,
    ) -> Result<Self, String> {
        // From here on it only writes, which needs little of the file at hand.
        let _ = conn.pragma_update(None, "cache_size", -256);
        let _ = conn.release_memory();
        let (changes, received) = mpsc::channel::<Change>();
        let left = left.into_iter().map(|change| (change.item(), change));
        let (left, unsaved): (BTreeMap<_, _>, PathBuf) = (left.collect(), dir.join(UNSAVED));
        let thread = std::thread::Builder::new()
            .name("planner".into())
            .spawn(move || write(&mut conn, left, &unsaved, &received, &failed))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            changes: Some(changes),
            thread: Some(thread),
        })
    }

    pub(super) fn send(&self, change: Change) {
        if let Some(changes) = &self.changes {
            let _ = changes.send(change);
        }
    }

    /// Waits until all changes are stored, or kept for the next time. The
    /// error says why some are not.
    pub(super) fn finish(&mut self) -> Result<(), String> {
        self.changes.take();
        let ended = self.thread.take().map(JoinHandle::join);
        ended.map_or(Ok(()), |ended| {
            ended.unwrap_or_else(|_| Err("the writer has crashed".into()))
        })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
