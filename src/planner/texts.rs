//! The items' details, which stay in the store: all of them would take more
//! memory than everything else rn holds. Each thread that reads them has a
//! connection of its own.

use super::{Item, store};
use rusqlite::Connection;
use std::io::Read;
use std::path::Path;

/// Bytes that `start_of` reads.
const MOST_OF_START: u64 = 4096;

#[derive(Default)]
pub struct Texts {
    /// None for a planner without a file.
    store: Option<Connection>,
}

impl Texts {
    /// Those of the store in `dir`; none without one.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join(store::FILE);
        let store = path.exists().then(|| store::open_read_only(&path));
        Ok(Self {
            store: store.transpose()?,
        })
    }

    /// The details of `item`.
    pub fn of(&self, item: &Item) -> Result<String, String> {
        if let Some(details) = &item.details {
            return Ok(details.to_string());
        }
        let store = self.store.as_ref().ok_or("there is no store")?;
        let read = || {
            let mut query = store.prepare_cached("SELECT details FROM items WHERE id = ?1")?;
            query.query_row([item.id], |row| row.get(0))
        };
        read().map_err(|e: rusqlite::Error| e.to_string())
    }

    /// How the details of `item` start: enough for a few lines, without
    /// reading all of a long one.
    pub fn start_of(&self, item: &Item) -> String {
        if item.details.is_some() {
            return self.of(item).unwrap_or_default();
        }
        let Some(store) = &self.store else {
            return String::new();
        };
        let read = || -> Option<String> {
            let main = rusqlite::MAIN_DB;
            let blob = store.blob_open(main, "items", "details", item.id, true);
            let mut start = Vec::new();
            blob.ok()?
                .take(MOST_OF_START)
                .read_to_end(&mut start)
                .ok()?;
            // The last letter can be cut in two.
            Some(start.utf8_chunks().next()?.valid().into())
        };
        read().unwrap_or_default()
    }

    /// Lets go of what it keeps in memory, for a hidden window.
    pub fn release(&self) {
        if let Some(store) = &self.store {
            let _ = store.release_memory();
        }
    }

    /// The ids, in order, of the items whose stored details have words that
    /// start with those of `query`.
    pub(super) fn with_words(&self, query: &str) -> Result<Vec<i64>, String> {
        let words = query.split(|c: char| !c.is_alphanumeric());
        let words = words.filter(|word| !word.is_empty());
        // As the index has them (see `store::SCHEMA`).
        let words: Vec<String> = words
            .map(|word| format!("\"{}\"*", word.replace(['đ', 'Đ'], "d")))
            .collect();
        let Some(store) = self.store.as_ref().filter(|_| !words.is_empty()) else {
            return Ok(Vec::new());
        };
        let find = || {
            let mut find = store
                .prepare_cached("SELECT rowid FROM words WHERE words MATCH ?1 ORDER BY rowid")?;
            let found = find.query_map([words.join(" ")], |row| row.get(0))?;
            found.collect::<rusqlite::Result<Vec<i64>>>()
        };
        find().map_err(|e: rusqlite::Error| e.to_string())
    }
}
