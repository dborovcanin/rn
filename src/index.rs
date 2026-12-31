//! `rn index`: the file index. A flat file of absolute paths, one per line,
//! directories ending in `/`, written beside the old one and renamed over
//! it, so a reader never sees half of it. The daemon maps it (see `files`).

use crate::config;
use ignore::{WalkBuilder, WalkState};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Skipped everywhere, on top of `[files] exclude` and ignore files.
pub const EXCLUDE: &[&str] = &[
    // Version control, build output and package caches.
    ".git",
    "node_modules",
    "target",
    ".cache",
    ".venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".gradle",
    ".cargo",
    ".rustup",
    ".npm",
    "~/go/pkg",
    "~/.docker",
    // What browsers and Electron apps keep under ~/.config.
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "GrShaderCache",
    "ShaderCache",
    "CachedData",
    "Service Worker",
    "IndexedDB",
    "blob_storage",
    "Crashpad",
    "~/.local/share/Trash",
];

/// The index's path.
pub fn path() -> PathBuf {
    crate::dirs::cache().join("files.idx")
}

/// What to skip: names match any entry so named, paths match one entry.
pub struct Exclude {
    names: HashSet<OsString>,
    paths: Vec<PathBuf>,
}

impl Exclude {
    pub fn new(extra: &[String]) -> Self {
        let mut names = HashSet::new();
        let mut paths = Vec::new();
        for item in EXCLUDE
            .iter()
            .copied()
            .chain(extra.iter().map(String::as_str))
        {
            if item.contains('/') {
                let path = crate::dirs::expand(item);
                paths.push(if path.is_absolute() {
                    path
                } else {
                    crate::dirs::expand("~").join(path)
                });
            } else {
                names.insert(OsString::from(item));
            }
        }
        Self { names, paths }
    }

    pub fn skips(&self, path: &Path) -> bool {
        path.file_name().is_some_and(|n| self.names.contains(n))
            || self.paths.iter().any(|p| p == path)
    }
}

/// The folders to walk, as whole paths. One that is not is in the home directory, as in `exclude`.
fn roots(dirs: &[String]) -> Vec<PathBuf> {
    let home = crate::dirs::expand("~");
    dirs.iter()
        .filter_map(|dir| std::path::absolute(home.join(crate::dirs::expand(dir))).ok())
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Walks `config.dirs` and writes the index to `out`: the number of paths.
pub fn build(config: &config::Files, out: &Path) -> io::Result<usize> {
    let roots = roots(&config.dirs);
    let Some((first, rest)) = roots.split_first() else {
        return Err(io::Error::other("none of the [files] dirs exists"));
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Scheduled and manual builds may overlap. Hold the lock from the
    // start of the walk so publication has the same order as the scans.
    let _lock = lock_index(out)?;
    let (pending, file) = PendingIndex::create(out)?;
    let file = io::BufWriter::with_capacity(1 << 20, file);
    let shared = Arc::new(Mutex::new(Sink {
        file,
        count: 0,
        error: None,
    }));

    let exclude = Arc::new(Exclude::new(&config.exclude));
    let mut walk = WalkBuilder::new(first);
    for dir in rest {
        walk.add(dir);
    }
    let filter = exclude.clone();
    walk.hidden(false)
        .follow_links(false)
        .filter_entry(move |entry| !filter.skips(entry.path()));
    walk.build_parallel().run(|| {
        let mut local = Local {
            buf: Vec::with_capacity(1 << 16),
            count: 0,
            shared: shared.clone(),
        };
        Box::new(move |entry| {
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if entry.depth() == 0 {
                return WalkState::Continue;
            }
            let bytes = entry.path().as_os_str().as_bytes();
            if bytes.contains(&b'\n') {
                return WalkState::Continue;
            }
            local.buf.extend_from_slice(bytes);
            if entry.file_type().is_some_and(|t| t.is_dir()) {
                local.buf.push(b'/');
            }
            local.buf.push(b'\n');
            local.count += 1;
            if local.buf.len() >= 1 << 16 {
                local.flush();
            }
            WalkState::Continue
        })
    });
    let sink = Arc::try_unwrap(shared)
        .map_err(|_| io::Error::other("the walk did not finish"))?
        .into_inner()
        .map_err(|_| io::Error::other("a walker panicked"))?;
    if let Some(error) = sink.error {
        return Err(error);
    }
    sink.file
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    std::fs::rename(&pending.0, out)?;
    Ok(sink.count)
}

fn lock_index(out: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(out.with_extension("lock"))?;
    loop {
        // SAFETY: lock owns the descriptor and releases the lock on drop.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(lock);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

struct PendingIndex(PathBuf);

impl PendingIndex {
    fn create(out: &Path) -> io::Result<(Self, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = out.with_extension(format!("{}.{}.tmp", std::process::id(), n));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for PendingIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Sink {
    file: io::BufWriter<std::fs::File>,
    count: usize,
    error: Option<io::Error>,
}

/// One walker thread's lines, handed to the file in large pieces.
struct Local {
    buf: Vec<u8>,
    count: usize,
    shared: Arc<Mutex<Sink>>,
}

impl Local {
    fn flush(&mut self) {
        if let Ok(mut sink) = self.shared.lock() {
            if sink.error.is_none()
                && let Err(error) = sink.file.write_all(&self.buf)
            {
                sink.error = Some(error);
            }
            sink.count += self.count;
        }
        self.buf.clear();
        self.count = 0;
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Lowest CPU and I/O priority, for the indexer: it should never be felt.
pub fn be_idle() {
    // SAFETY: plain syscalls on this process.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            0,
            IOPRIO_CLASS_IDLE << 13,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[&str]) {
        for f in files {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
    }

    #[test]
    fn index_lists_files_and_dirs_and_skips_excluded() {
        let root = std::env::temp_dir().join(format!("rn-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        tree(
            &root,
            &[
                "docs/report.md",
                "docs/.hidden.txt",
                "proj/src/main.rs",
                "proj/target/debug/big",
                "proj/node_modules/x/index.js",
                "proj/.git/HEAD",
                "music/song.flac",
                "proj/ignored.log",
            ],
        );
        std::fs::write(root.join("proj/.ignore"), "*.log\n").unwrap();
        let out = root.with_extension("out").join("files.idx");
        let config = config::Files {
            dirs: vec![root.to_string_lossy().into_owned()],
            exclude: vec!["music".into()],
            ..config::Files::default()
        };
        let count = build(&config, &out).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort();
        let base = root.to_string_lossy();
        let rel: Vec<String> = lines
            .iter()
            .map(|l| l.replacen(base.as_ref(), "", 1))
            .collect();
        assert_eq!(
            rel,
            [
                "/docs/",
                "/docs/.hidden.txt",
                "/docs/report.md",
                "/proj/",
                "/proj/.ignore",
                "/proj/src/",
                "/proj/src/main.rs",
            ]
        );
        assert_eq!(count, rel.len());
        assert_eq!(std::fs::read_dir(out.parent().unwrap()).unwrap().count(), 2);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(root.with_extension("out")).unwrap();
    }

    #[test]
    fn relative_dirs_are_in_the_home_directory() {
        let home = std::env::var("HOME").unwrap();
        let of = |dirs: &[&str]| roots(&dirs.iter().map(|d| d.to_string()).collect::<Vec<_>>());
        assert_eq!(
            of(&["~", ".", "/", "/no/such"]),
            [&home, &home, "/"].map(PathBuf::from)
        );
    }

    #[test]
    fn parallel_rebuilds_preserve_the_previous_mapping() {
        let root = std::env::temp_dir().join(format!("rn-index-rebuild-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        tree(
            &root,
            &["old/original.txt", "first/one.txt", "second/two.txt"],
        );
        let out = root.join("files.idx");
        let config = |sub: &str| config::Files {
            dirs: vec![root.join(sub).to_string_lossy().into_owned()],
            ..config::Files::default()
        };
        assert_eq!(build(&config("old"), &out).unwrap(), 1);
        let previous = crate::files::FileIndex::open(&out);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| build(&config("first"), &out));
            let second = scope.spawn(|| build(&config("second"), &out));
            assert_eq!(first.join().unwrap().unwrap(), 1);
            assert_eq!(second.join().unwrap().unwrap(), 1);
        });
        let published = std::fs::read_to_string(&out).unwrap();
        assert_eq!(published.lines().count(), 1);
        assert!(published.ends_with("/one.txt\n") || published.ends_with("/two.txt\n"));
        let hits = previous.search("original", 1, &|| false).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].path.ends_with("/original.txt"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
