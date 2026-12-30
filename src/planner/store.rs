//! `planner.db`: the items, read once when the planner opens and written on
//! a thread of its own. A change that cannot be stored is reported and tried
//! again, and a file that cannot be used is reported: a reminder must not be
//! lost in silence.

use super::{DayState, Item, Repeat};
use chrono::{NaiveDate, NaiveTime};
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use std::collections::BTreeMap;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

const VERSION: i64 = 1;

/// `uid` and `rrule` are an iCalendar event's, for exchanging items with
/// other calendars. `day` and `time` are local, as is `occurrences.day`: the
/// day of a repeat that is done or left out.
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
CREATE TABLE occurrences (
    item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
    day TEXT NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (item, day)
) WITHOUT ROWID;
PRAGMA user_version = 1;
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
    let path = dir.join("planner.db");
    // SQLite gives its other files the permissions of this one.
    std::fs::File::options()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let mut conn = Connection::open(&path).map_err(|e| e.to_string())?;
    let version = prepare(&mut conn).map_err(|e| e.to_string())?;
    supported(version)?;
    Ok(conn)
}

/// The items in `dir`, read without changing anything; none without a store.
pub(super) fn read_only(dir: &Path) -> Result<Vec<Item>, String> {
    let path = dir.join("planner.db");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let read = || {
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        let version = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok((version, conn))
    };
    let (version, conn) = read().map_err(|e: rusqlite::Error| e.to_string())?;
    supported(version)?;
    load(&conn).map(|(items, _)| items)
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
    conn.busy_timeout(Duration::from_secs(2))?;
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

/// Every item, and the highest id there is. One that cannot be read is left
/// out, and in the store.
pub(super) fn load(conn: &Connection) -> Result<(Vec<Item>, i64), String> {
    let read = || -> rusqlite::Result<_> {
        let mut items = Vec::new();
        let mut last = 0;
        let mut query = conn.prepare(
            "SELECT id, title, details, day, time, rrule, done, handled_until, snoozed_until
             FROM items ORDER BY id",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            last = row.get(0)?;
            let (day, time, rule): (String, Option<String>, Option<String>) =
                (row.get(3)?, row.get(4)?, row.get(5)?);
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
                details: row.get(2)?,
                day,
                time,
                repeat,
                done: row.get(6)?,
                handled_until: row.get(7)?,
                snoozed_until: row.get(8)?,
                days: Default::default(),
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

fn store(conn: &mut Connection, change: &Change) -> rusqlite::Result<()> {
    let item = match change {
        Change::Save(item) => item,
        Change::Delete(id) => {
            return conn
                .execute("DELETE FROM items WHERE id = ?1", [id])
                .map(drop);
        }
    };
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO items (id, title, details, day, time, rrule, done, handled_until, snoozed_until)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (id) DO UPDATE SET title = ?2, details = ?3, day = ?4, time = ?5, rrule = ?6,
             done = ?7, handled_until = ?8, snoozed_until = ?9, updated_at = unixepoch()",
        params![
            item.id,
            item.title,
            item.details,
            item.day.to_string(),
            item.time.map(|time| time.format("%H:%M:%S").to_string()),
            item.repeat.map(|repeat| repeat.rule(item.day)),
            item.done,
            item.handled_until,
            item.snoozed_until,
        ],
    )?;
    tx.execute("DELETE FROM occurrences WHERE item = ?1", [item.id])?;
    for (day, state) in &item.days {
        tx.execute(
            "INSERT INTO occurrences (item, day, state) VALUES (?1, ?2, ?3)",
            params![item.id, day.to_string(), state.name()],
        )?;
    }
    tx.commit()
}

/// How long after a failure all that is left is tried again. It doubles each
/// time, up to the longest.
const RETRY: Duration = Duration::from_millis(500);
const LONGEST_RETRY: Duration = Duration::from_secs(60);

/// Stores changes as they come. Those that fail are kept, the last one of each
/// item, and tried again; `failed` gets the reason when the first one does.
fn write(
    conn: &mut Connection,
    changes: &mpsc::Receiver<Change>,
    failed: &async_channel::Sender<String>,
) {
    let mut left: BTreeMap<i64, Change> = BTreeMap::new();
    let mut wait = RETRY;
    loop {
        let next = match left.is_empty() {
            true => changes.recv().map_err(|_| RecvTimeoutError::Disconnected),
            false => changes.recv_timeout(wait),
        };
        let ends = matches!(next, Err(RecvTimeoutError::Disconnected));
        let told = !left.is_empty();
        for change in next.into_iter().chain(changes.try_iter()) {
            left.insert(change.item(), change);
        }
        let mut error = None;
        // One that is wrong in itself must not keep back the others, but each
        // would wait as long for a file in use.
        left.retain(|_, change| match &error {
            Some(error) if is_busy(error) => true,
            _ => match store(conn, change) {
                Ok(()) => false,
                Err(found) => {
                    error = Some(found);
                    true
                }
            },
        });
        match error {
            None => wait = RETRY,
            Some(error) => {
                eprintln!("rn: planner: {} changes not stored: {error}", left.len());
                if told {
                    wait = (wait * 2).min(LONGEST_RETRY);
                } else {
                    let _ = failed.try_send(error.to_string());
                }
            }
        }
        if ends {
            return;
        }
    }
}

fn is_busy(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}

/// Stores changes on a thread of its own; dropping it waits for the last.
pub(super) struct Writer {
    changes: Option<mpsc::Sender<Change>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    /// `failed` gets the reason when changes cannot be stored for now.
    pub(super) fn start(
        mut conn: Connection,
        failed: async_channel::Sender<String>,
    ) -> Result<Self, String> {
        let (changes, received) = mpsc::channel::<Change>();
        let thread = std::thread::Builder::new()
            .name("planner".into())
            .spawn(move || write(&mut conn, &received, &failed))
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
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.changes.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
