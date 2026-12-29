//! A frontend's snapshot of clipboard history while it is in use.

use super::{Entry, Store, boost};
use crate::rank::Ranker;
use std::path::{Path, PathBuf};

pub struct History {
    store: Option<Store>,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edit {
    TogglePin,
    Delete,
}

/// An edit to store. Doing it again changes nothing more.
#[derive(Debug, Clone)]
pub struct PendingEdit {
    dir: PathBuf,
    id: i64,
    /// Pinned or not; `None` deletes the entry.
    pinned: Option<bool>,
}

impl PendingEdit {
    /// Stores the edit. Waits for the disk, and for a copy being recorded.
    pub fn run(&self) -> rusqlite::Result<()> {
        let store = Store::open(&self.dir)?;
        match self.pinned {
            Some(pinned) => store.set_pinned(self.id, pinned),
            None => store.delete(self.id),
        }
    }
}

impl History {
    pub fn open(data: &Path) -> Self {
        let store = Store::open_read_only(data);
        let entries = store
            .as_ref()
            .and_then(|store| store.list().ok())
            .unwrap_or_default();
        Self { store, entries }
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    pub fn entry(&self, id: i64) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Newest first for a blank query, with pinned entries leading.
    pub fn search<'a>(
        &'a self,
        ranker: &mut Ranker,
        query: &str,
        limit: usize,
        now: i64,
    ) -> impl Iterator<Item = &'a Entry> + use<'a> {
        let order = if query.trim().is_empty() {
            (0..self.entries.len().min(limit)).collect()
        } else {
            rank_entries(&self.entries, ranker, query, limit, now)
        };
        order.into_iter().map(|i| &self.entries[i])
    }

    pub fn content(&self, id: i64) -> Option<(Entry, Vec<u8>)> {
        self.store.as_ref()?.content(id).ok().flatten()
    }

    /// Edits a known entry of this snapshot; what is left to store.
    pub fn edit(&mut self, id: i64, edit: Edit) -> Option<PendingEdit> {
        let write = PendingEdit {
            dir: self.store.as_ref()?.dir.clone(),
            id,
            pinned: match (edit, self.entry(id)?.pinned) {
                (Edit::TogglePin, pinned) => Some(!pinned),
                (Edit::Delete, _) => None,
            },
        };
        self.apply(&write);
        Some(write)
    }

    /// Shows an edit that may not be stored yet.
    pub fn apply(&mut self, write: &PendingEdit) {
        let Some(pinned) = write.pinned else {
            self.entries.retain(|entry| entry.id != write.id);
            return;
        };
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == write.id) {
            entry.pinned = pinned;
        }
        // As `Store::list` has them.
        self.entries
            .sort_by_key(|e| std::cmp::Reverse((e.pinned, e.used_at, e.copy_order)));
    }
}

pub(crate) fn rank_entries(
    entries: &[Entry],
    ranker: &mut Ranker,
    query: &str,
    limit: usize,
    now: i64,
) -> Vec<usize> {
    ranker.rank_by(entries, query, limit, |i| boost(&entries[i], now))
}
