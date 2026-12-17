//! A watcher passes its recording session to every clip-store process.
//! The SQLite writer lock orders pause/resume with the final insert check.
use super::Store;
use rusqlite::TransactionBehavior;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SESSION: &str = "RN_CLIP_SESSION";
/// When the watcher was started, in Unix nanoseconds: it names the watcher.
const WATCH: &str = "RN_CLIP_WATCH";
/// A resumed watcher reports the clipboard as it starts, within this.
const SKIP_FRESH: Duration = Duration::from_secs(5);

pub struct Recording {
    state: PathBuf,
    generation: String,
    watch: Option<i64>,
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
        Ok(Self {
            state,
            generation,
            watch: None,
        })
    }

    pub fn configure(command: &mut std::process::Command) -> io::Result<()> {
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as i64);
        command.env(SESSION, Self::read(crate::dirs::state())?.generation);
        command.env(WATCH, started.to_string());
        Ok(())
    }

    pub(super) fn fresh(&self, now: i64) -> bool {
        self.watch.is_some_and(|watch| {
            (0..=SKIP_FRESH.as_secs() as i64).contains(&(now - watch / 1_000_000_000))
        })
    }

    // A deletion must never reset the watcher. Only its first report can
    // replay the clipboard, and an empty clipboard may produce no report.
    pub(super) fn initial_report(&self, tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<bool> {
        let Some(watch) = self.watch else {
            return Ok(false);
        };
        let changed = tx.execute(
            "INSERT INTO clipboard_watcher (id, started) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET started = excluded.started
             WHERE started != excluded.started",
            [watch],
        )?;
        Ok(changed != 0)
    }

    pub(super) fn ignored_report(&self, store: &mut Store) -> rusqlite::Result<()> {
        let tx = store
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self
            .current()
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?
        {
            self.initial_report(&tx)?;
        }
        tx.commit()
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
            watch: std::env::var(WATCH).ok().and_then(|v| v.parse().ok()),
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
    // report that never came cannot drop a later copy. A skipped report also
    // counts as this watcher's replay of a deleted copy.
    fn skip_initial(&self, store: &mut Store) -> io::Result<bool> {
        let tx = store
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
        let skip = owner == self.generation && age.is_ok_and(|age| age < SKIP_FRESH);
        if skip {
            self.initial_report(&tx).map_err(io::Error::other)?;
            tx.commit().map_err(io::Error::other)?;
        }
        Ok(skip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::hash;
    use crate::clipboard::tests::{NO_LIMITS, store};

    fn watcher(state: &Path, started: i64) -> Recording {
        Recording {
            watch: Some(started * 1_000_000_000),
            ..Recording::read(state.to_path_buf()).unwrap()
        }
    }

    #[test]
    fn replay_window_includes_the_fifth_whole_second() {
        let session = Recording {
            state: PathBuf::new(),
            generation: String::new(),
            watch: Some(10_900_000_000),
        };
        assert!(session.fresh(15));
        assert!(!session.fresh(16));
    }

    fn deleted(db: &Store) -> Vec<String> {
        let mut rows = db
            .conn
            .prepare("SELECT hash FROM deleted_clipboard")
            .unwrap();
        rows.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn deleting_does_not_rearm_the_same_watcher() {
        let (mut db, dir) = store("deleted-recopy");
        let session = watcher(&dir.join("state"), 10);
        let copy = |db: &mut Store| {
            db.insert_if_current("text/plain", b"copy", 10, NO_LIMITS, Some(&session))
                .unwrap()
        };
        let id = copy(&mut db).unwrap();
        db.delete(id).unwrap();
        assert!(copy(&mut db).is_some());
        assert!(deleted(&db).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deleted_copy_survives_restarts_until_copied_again() {
        let (mut db, dir) = store("deleted-replay");
        let state = dir.join("state");
        let copy = |db: &mut Store, session: &Recording, bytes: &[u8], now| {
            db.insert_if_current("text/plain", bytes, now, NO_LIMITS, Some(session))
                .unwrap()
        };
        let first = watcher(&state, 1);
        let old = copy(&mut db, &first, b"old", 1).unwrap();
        let id = copy(&mut db, &first, b"current", 2).unwrap();
        db.delete(old).unwrap();
        assert!(
            deleted(&db).is_empty(),
            "an older copy is not on the clipboard"
        );
        db.delete(id).unwrap();
        assert_eq!(deleted(&db), [hash("text/plain", b"current")]);
        for started in [10, 20] {
            db = Store::open(&dir).unwrap();
            let session = watcher(&state, started);
            assert_eq!(copy(&mut db, &session, b"current", started + 1), None);
            assert!(db.list().unwrap().is_empty());
        }
        // The same watcher reports a real copy of the same content.
        let fresh = copy(&mut db, &watcher(&state, 20), b"current", 22).unwrap();
        assert!(deleted(&db).is_empty());
        db.delete(fresh).unwrap();
        let other = copy(&mut db, &watcher(&state, 30), b"other", 30).unwrap();
        assert!(
            deleted(&db).is_empty(),
            "a new copy replaces the deleted one"
        );
        db.delete(other).unwrap();
        let late = SKIP_FRESH.as_secs() as i64 + 1;
        assert!(copy(&mut db, &watcher(&state, 40), b"other", 40 + late).is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_ignored_first_report_allows_a_real_copy() {
        let (mut db, dir) = store("deleted-ignored");
        let id = db
            .insert("text/plain", b"copy", 1, NO_LIMITS)
            .unwrap()
            .unwrap();
        db.delete(id).unwrap();
        let session = watcher(&dir.join("state"), 10);
        session.ignored_report(&mut db).unwrap();
        assert!(
            db.insert_if_current("text/plain", b"copy", 11, NO_LIMITS, Some(&session))
                .unwrap()
                .is_some()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_skipped_resume_report_is_the_replay_of_a_deleted_copy() {
        let (mut db, dir) = store("deleted-resume");
        let state = dir.join("state");
        let first = watcher(&state, 1);
        let id = db
            .insert_if_current("text/plain", b"copy", 1, NO_LIMITS, Some(&first))
            .unwrap()
            .unwrap();
        db.delete(id).unwrap();
        Recording::transition(&mut db, &state, true).unwrap();
        Recording::transition(&mut db, &state, false).unwrap();
        let resumed = watcher(&state, 10);
        assert!(resumed.skip_initial(&mut db).unwrap());
        let again = db
            .insert_if_current("text/plain", b"copy", 11, NO_LIMITS, Some(&resumed))
            .unwrap();
        assert!(
            again.is_some(),
            "a real copy after the skipped report is kept"
        );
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
