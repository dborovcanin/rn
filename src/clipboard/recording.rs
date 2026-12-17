//! A watcher passes its recording session to every clip-store process.
//! The SQLite writer lock orders pause/resume with the final insert check.
use super::Store;
use rusqlite::TransactionBehavior;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SESSION: &str = "RN_CLIP_SESSION";
/// A resumed watcher reports the clipboard as it starts, within this.
pub(super) const SKIP_FRESH: Duration = Duration::from_secs(5);

pub struct Recording {
    state: PathBuf,
    generation: String,
}

impl Recording {
    pub fn paused() -> bool {
        crate::dirs::state()
            .join("clipboard-paused")
            .try_exists()
            .unwrap_or(true)
    }

    fn read(state: PathBuf) -> io::Result<Self> {
        let generation = match fs::read_to_string(state.join("clipboard-session")) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { state, generation })
    }

    pub fn configure(command: &mut std::process::Command) -> io::Result<()> {
        let data = crate::dirs::data();
        if data.join("clipboard.db").try_exists()? {
            let store = Store::open(&data).map_err(io::Error::other)?;
            Self::watch_started(&store, super::now()).map_err(io::Error::other)?;
        }
        command.env(SESSION, Self::read(crate::dirs::state())?.generation);
        Ok(())
    }

    fn watch_started(store: &Store, now: i64) -> rusqlite::Result<()> {
        store
            .conn
            .execute("UPDATE deleted_clipboard SET started = ?1", [now])?;
        Ok(())
    }

    pub fn set_paused(paused: bool) -> Result<(), String> {
        let mut store = Store::open(&crate::dirs::data()).map_err(|e| e.to_string())?;
        Self::transition(&mut store, &crate::dirs::state(), paused).map_err(|e| e.to_string())
    }

    fn transition(store: &mut Store, state: &Path, paused: bool) -> io::Result<()> {
        let tx = store
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        fs::create_dir_all(state)?;
        let marker = state.join("clipboard-paused");
        if paused {
            fs::write(marker, "")?;
        } else {
            // Publish a fresh generation before removing the pause marker.
            let generation: String = tx
                .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))
                .map_err(io::Error::other)?;
            super::write_atomic(&state.join("clipboard-session"), generation.as_bytes())?;
            let skip = state.join("clipboard-skip");
            super::write_atomic(&skip, generation.as_bytes())?;
            if let Err(error) = fs::remove_file(marker)
                && error.kind() != io::ErrorKind::NotFound
            {
                // Still paused: no watcher of this generation will run.
                let _ = fs::remove_file(skip);
                return Err(error);
            }
        }
        // The transaction only holds the writer lock, it changes no rows.
        Ok(())
    }

    pub(super) fn current(&self) -> io::Result<bool> {
        Ok(!self.state.join("clipboard-paused").try_exists()?
            && Self::read(self.state.clone())?.generation == self.generation)
    }

    pub(super) fn callback() -> io::Result<Option<Self>> {
        let session = Self {
            state: crate::dirs::state(),
            generation: std::env::var(SESSION).unwrap_or_default(),
        };
        if !session.current()? {
            return Ok(None);
        }
        if session.state.join("clipboard-skip").try_exists()? {
            let mut store = Store::open(&crate::dirs::data()).map_err(io::Error::other)?;
            if session.skip_initial(&mut store)? {
                return Ok(None);
            }
        }
        Ok(Some(session))
    }

    // Only the resumed watcher can consume its initial clipboard report.
    // The marker names that watcher's generation and expires quickly, so a
    // report that never came cannot drop a later copy.
    fn skip_initial(&self, store: &mut Store) -> io::Result<bool> {
        let _tx = store
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        if !self.current()? {
            return Ok(true);
        }
        let path = self.state.join("clipboard-skip");
        let (owner, age) = match fs::read_to_string(&path) {
            Ok(owner) => (owner, fs::metadata(&path)?.modified()?.elapsed()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        fs::remove_file(&path)?;
        Ok(owner == self.generation && age.is_ok_and(|age| age < SKIP_FRESH))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::tests::{NO_LIMITS, store};

    #[test]
    fn deleted_copy_survives_restarts_until_copied_again() {
        let (mut db, dir) = store("deleted-replay");
        let session = Recording::read(dir.join("state")).unwrap();
        let copy = |db: &mut Store, bytes: &[u8], now| {
            db.insert_if_current("text/plain", bytes, now, NO_LIMITS, Some(&session))
                .unwrap()
        };
        let old = copy(&mut db, b"old", 1).unwrap();
        let id = copy(&mut db, b"current", 2).unwrap();
        db.delete(id).unwrap();
        db.delete(old).unwrap();
        for now in [10, 20] {
            db = Store::open(&dir).unwrap();
            Recording::watch_started(&db, now).unwrap();
            assert_eq!(copy(&mut db, b"current", now), None);
            assert!(db.list().unwrap().is_empty());
        }
        let fresh = copy(&mut db, b"current", 21).unwrap();
        db.delete(fresh).unwrap();
        Recording::watch_started(&db, 30).unwrap();
        let other = copy(&mut db, b"other", 30).unwrap();
        db.delete(other).unwrap();
        Recording::watch_started(&db, 40).unwrap();
        assert!(copy(&mut db, b"other", 50).is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stale_callbacks_cannot_write_or_consume_the_resume_report() {
        let (mut db, dir) = store("recording");
        let state = dir.join("state");
        let old = Recording::read(state.clone()).unwrap();
        Recording::transition(&mut db, &state, true).unwrap();
        let insert = |db: &mut Store, session| {
            db.insert_if_current("text/plain", b"copy", 1, NO_LIMITS, Some(session))
                .unwrap()
        };
        assert_eq!(insert(&mut db, &old), None);
        Recording::transition(&mut db, &state, false).unwrap();
        let new = Recording::read(state.clone()).unwrap();
        assert!(old.skip_initial(&mut db).unwrap());
        assert_eq!(insert(&mut db, &old), None);
        assert!(new.skip_initial(&mut db).unwrap());
        assert!(!new.skip_initial(&mut db).unwrap());
        assert!(insert(&mut db, &new).is_some());
        assert!(Recording::transition(&mut db, &dir.join("clipboard.db"), true).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stale_or_foreign_skip_marker_keeps_the_copy() {
        let (mut db, dir) = store("recording-skip");
        let state = dir.join("state");
        Recording::transition(&mut db, &state, false).unwrap();
        let session = Recording::read(state.clone()).unwrap();
        let skip = state.join("clipboard-skip");
        fs::write(&skip, "another generation").unwrap();
        assert!(!session.skip_initial(&mut db).unwrap());
        assert!(!skip.exists());
        fs::write(&skip, &session.generation).unwrap();
        let old = std::time::SystemTime::now() - SKIP_FRESH * 2;
        fs::File::options()
            .write(true)
            .open(&skip)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(!session.skip_initial(&mut db).unwrap());
        assert!(!skip.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_resume_leaves_no_skip_marker() {
        let (mut db, dir) = store("recording-fail");
        let state = dir.join("state");
        // A directory as the marker: removing it as a file fails.
        fs::create_dir_all(state.join("clipboard-paused")).unwrap();
        assert!(Recording::transition(&mut db, &state, false).is_err());
        assert!(!state.join("clipboard-skip").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
