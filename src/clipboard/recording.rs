//! A watcher passes its recording session to every clip-store process.
//! The SQLite writer lock orders pause/resume with the final insert check.
use super::Store;
use rusqlite::TransactionBehavior;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const SESSION: &str = "RN_CLIP_SESSION";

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
        command.env(SESSION, Self::read(crate::dirs::state())?.generation);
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
            fs::write(state.join("clipboard-skip"), "")?;
            fs::remove_file(marker)?;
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
    fn skip_initial(&self, store: &mut Store) -> io::Result<bool> {
        let _tx = store
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        if !self.current()? {
            return Ok(true);
        }
        match fs::remove_file(self.state.join("clipboard-skip")) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::tests::{NO_LIMITS, store};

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
}
