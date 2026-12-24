//! A frontend's snapshot of clipboard history while it is in use.

use super::{Entry, Store, boost};
use crate::rank::Ranker;
use std::path::Path;

pub struct History {
    store: Option<Store>,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edit {
    TogglePin,
    Delete,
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

    /// Writes an edit for a known entry. Reopen the snapshot to see the edit.
    pub fn edit(&self, id: i64, edit: Edit) -> rusqlite::Result<bool> {
        let (Some(store), Some(entry)) = (&self.store, self.entry(id)) else {
            return Ok(false);
        };
        let store = Store::open(&store.dir)?;
        match edit {
            Edit::TogglePin => store.set_pinned(id, !entry.pinned)?,
            Edit::Delete => store.delete(id)?,
        }
        Ok(true)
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
