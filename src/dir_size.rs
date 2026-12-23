//! What a folder takes on disk, as `du -x` counts it: allocated blocks,
//! hard links once, links not followed, other file systems left out.

use ignore::{WalkBuilder, WalkState};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const THREADS: usize = 4;

/// One count: read by the window while a worker adds to it.
#[derive(Debug, Default)]
pub struct Progress {
    bytes: AtomicU64,
    stopped: AtomicBool,
}

impl Progress {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Ends the count soon; it has no result then.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub bytes: u64,
    /// False when a folder inside may not be read, so there is more.
    pub complete: bool,
}

/// Counts `dir`, adding to `progress` on the way; `None` once stopped.
pub fn measure(dir: &Path, progress: &Progress) -> Option<Size> {
    // The folder itself may be reached by a link.
    let dir = dir.canonicalize().ok()?;
    let linked = Mutex::new(HashSet::new());
    let unread = AtomicBool::new(false);
    WalkBuilder::new(dir)
        .standard_filters(false)
        .follow_links(false)
        .same_file_system(true)
        .threads(THREADS)
        .build_parallel()
        .run(|| {
            Box::new(|entry| {
                if progress.is_stopped() {
                    return WalkState::Quit;
                }
                let meta = match entry.and_then(|entry| entry.metadata()) {
                    Ok(meta) => meta,
                    Err(error) => {
                        let kind = error.io_error().map(|e| e.kind());
                        if kind == Some(ErrorKind::PermissionDenied) {
                            unread.store(true, Ordering::Relaxed);
                        }
                        return WalkState::Continue;
                    }
                };
                let first = meta.is_dir()
                    || meta.nlink() == 1
                    || linked.lock().unwrap().insert((meta.dev(), meta.ino()));
                if first {
                    progress
                        .bytes
                        .fetch_add(meta.blocks() * 512, Ordering::Relaxed);
                }
                WalkState::Continue
            })
        });
    (!progress.is_stopped()).then(|| Size {
        bytes: progress.bytes(),
        complete: !unread.into_inner(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_counts_everything_in_it_once() {
        let base = std::env::temp_dir().join(format!("rn-dir-size-{}", std::process::id()));
        let dir = base.join("dir");
        std::fs::create_dir_all(dir.join("node_modules/.hidden")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        // Ignore files are for searching, not for what takes space.
        std::fs::write(dir.join(".ignore"), "*").unwrap();
        std::fs::write(dir.join("node_modules/.hidden/big"), vec![1; 300_000]).unwrap();
        std::fs::write(dir.join("small"), "x").unwrap();
        std::fs::write(base.join("outside/other"), vec![1; 500_000]).unwrap();
        let blocks = |path: &str| {
            let meta = std::fs::symlink_metadata(dir.join(path)).unwrap();
            meta.blocks() * 512
        };
        std::fs::hard_link(dir.join("small"), dir.join("same")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), dir.join("link")).unwrap();
        let expected: u64 = [
            "",
            ".ignore",
            "node_modules",
            "node_modules/.hidden",
            "node_modules/.hidden/big",
            "small",
            "link",
        ]
        .map(blocks)
        .iter()
        .sum();
        let whole = Some(Size {
            bytes: expected,
            complete: true,
        });
        assert_eq!(measure(&dir, &Progress::default()), whole);
        // Reached by a link, it is the folder that counts.
        std::os::unix::fs::symlink(&dir, base.join("to-dir")).unwrap();
        assert_eq!(measure(&base.join("to-dir"), &Progress::default()), whole);

        let stopped = Progress::default();
        stopped.stop();
        assert_eq!(measure(&dir, &stopped), None);
        assert_eq!(measure(&base.join("gone"), &Progress::default()), None);
        std::fs::remove_dir_all(base).unwrap();
    }
}
