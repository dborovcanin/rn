//! `rn index`: the file index. A flat file of absolute paths, one per line,
//! directories ending in `/`, written beside the old one and renamed over
//! it, so a reader never sees half of it. The daemon maps it (see `files`).

use crate::config;
use ignore::{WalkBuilder, WalkState};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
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

/// Walks `config.dirs` and writes the index to `out`: the number of paths.
pub fn build(config: &config::Files, out: &Path) -> io::Result<usize> {
    let dirs: Vec<PathBuf> = config
        .dirs
        .iter()
        .map(|d| crate::dirs::expand(d))
        .filter(|d| d.is_dir())
        .collect();
    let Some((first, rest)) = dirs.split_first() else {
        return Err(io::Error::other("none of the [files] dirs exists"));
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = out.with_extension("tmp");
    let file = io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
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
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    sink.file
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    std::fs::rename(&tmp, out)?;
    Ok(sink.count)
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
        assert!(!out.with_extension("tmp").exists());
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(root.with_extension("out")).unwrap();
    }
}
