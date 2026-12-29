//! How often and how lately each item was picked: app launches and file
//! opens, under keys like `app:firefox.desktop` and `file:/home/u/a.txt`.
//! Kept in `$XDG_DATA_HOME/rn/frecency.db` and held in memory by the daemon,
//! a few dozen bytes per item ever picked.

use crate::rank::Signals;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    pub count: u32,
    pub last: i64,
}

pub struct Frecency {
    writer: Option<Writer>,
    /// Shared with the snapshots; copied by a pick only while one is held.
    uses: Arc<HashMap<String, Use>>,
}

/// Stores picks in order on a thread of its own: each waits for the disk,
/// and for whoever else holds the database. Dropping it waits for the last.
struct Writer {
    picks: Option<mpsc::Sender<(String, Use)>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    fn start(conn: Connection) -> Option<Self> {
        let (picks, received) = mpsc::channel::<(String, Use)>();
        let store = move || {
            for (key, used) in received {
                // Counts are stored whole: one that fails is made up for by
                // the next pick of the same item.
                if let Err(error) = conn.execute(
                    "INSERT INTO uses (key, count, last) VALUES (?1, ?2, ?3)
                     ON CONFLICT (key) DO UPDATE SET count = ?2, last = ?3",
                    params![key, used.count, used.last],
                ) {
                    eprintln!("rn: cannot store the use of {key}: {error}");
                }
            }
        };
        let thread = std::thread::Builder::new().name("frecency".into());
        Some(Self {
            thread: Some(thread.spawn(store).ok()?),
            picks: Some(picks),
        })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.picks.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Frecency {
    /// The table in `dir` (normally `dirs::data()`), loaded. Without a
    /// writable store, picks are still counted for this run.
    pub fn open(dir: &Path) -> Self {
        let conn = std::fs::create_dir_all(dir)
            .ok()
            .and_then(|_| Connection::open(dir.join("frecency.db")).ok())
            .filter(|conn| {
                conn.execute_batch(
                    "PRAGMA journal_mode = WAL;
                     CREATE TABLE IF NOT EXISTS uses (
                         key TEXT PRIMARY KEY, count INTEGER NOT NULL, last INTEGER NOT NULL
                     );",
                )
                .is_ok()
            });
        let uses = conn.as_ref().map(load).unwrap_or_default();
        Self {
            writer: conn.and_then(Writer::start),
            uses: Arc::new(uses),
        }
    }

    /// Waits for the picks so far to be stored, for a clean exit; later ones
    /// are not.
    pub fn close(&mut self) {
        self.writer.take();
    }

    /// The uses as they are now, for another thread: later picks here do not
    /// change it, and its own are not stored.
    pub fn snapshot(&self) -> Self {
        Self {
            writer: None,
            uses: self.uses.clone(),
        }
    }

    /// The table in `dir`, read without changing anything: for the API.
    pub fn open_read_only(dir: &Path) -> Self {
        let conn = Connection::open_with_flags(
            dir.join("frecency.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok();
        let uses = conn.as_ref().map(load).unwrap_or_default();
        // Never written through.
        Self {
            writer: None,
            uses: Arc::new(uses),
        }
    }

    /// Counts a pick of `key` at `now`, and has it stored meanwhile.
    pub fn record(&mut self, key: &str, now: i64) {
        let uses = Arc::make_mut(&mut self.uses);
        let entry = uses.entry(key.to_string()).or_insert(Use {
            count: 0,
            last: now,
        });
        entry.count = entry.count.saturating_add(1);
        entry.last = now;
        if let Some(picks) = self.writer.as_ref().and_then(|w| w.picks.as_ref()) {
            let _ = picks.send((key.to_string(), *entry));
        }
    }

    pub fn get(&self, key: &str) -> Option<Use> {
        self.uses.get(key).copied()
    }

    /// `key`'s use, as ranking signals.
    pub fn signals(&self, key: &str) -> Signals {
        self.get(key).map_or_else(Signals::default, |u| Signals {
            uses: u.count,
            last_used: u.last,
            ..Signals::default()
        })
    }

    /// Every key starting with `prefix`, such as `file:`.
    pub fn keys_with<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, Use)> + 'a {
        self.uses
            .iter()
            .filter(move |(k, _)| k.starts_with(prefix))
            .map(|(k, u)| (k.as_str(), *u))
    }
}

/// Every row of the table.
fn load(conn: &Connection) -> HashMap<String, Use> {
    let mut uses = HashMap::new();
    if let Ok(mut statement) = conn.prepare("SELECT key, count, last FROM uses")
        && let Ok(rows) = statement.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Use {
                    count: r.get(1)?,
                    last: r.get(2)?,
                },
            ))
        })
    {
        uses.extend(rows.flatten());
    }
    uses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_are_counted_and_kept_between_runs() {
        let dir = std::env::temp_dir().join(format!("rn-frecency-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut f = Frecency::open(&dir);
        f.record("app:a.desktop", 10);
        f.record("app:a.desktop", 20);
        let before = f.snapshot();
        f.record("file:/x", 30);
        assert_eq!(before.keys_with("file:").count(), 0);
        assert_eq!(before.get("app:a.desktop"), f.get("app:a.desktop"));
        drop(f);
        let f = Frecency::open(&dir);
        assert_eq!(f.get("app:a.desktop"), Some(Use { count: 2, last: 20 }));
        assert_eq!(f.keys_with("file:").count(), 1);
        assert_eq!(f.signals("app:nothing").uses, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
