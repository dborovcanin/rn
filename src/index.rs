//! `rn index`: the file index. A flat file with a line for each path:
//! directories as absolute paths ending in `/`, and after each the names of
//! the files in it (see `files`). So a folder is not told again for every file
//! in it, which would take three times as much. Written beside the old index
//! and renamed over it, so a reader never sees half of it. The daemon maps it.

use crate::config;
use ignore::{WalkBuilder, WalkState};
use memchr::{memchr, memchr_iter, memrchr};
use std::collections::{BTreeMap, HashSet};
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

/// The folders to walk, as whole paths, which is how an index tells folders
/// from names. One that is not is in the home directory, as in `exclude`.
fn roots(dirs: &[String]) -> Vec<PathBuf> {
    let home = crate::dirs::expand("~");
    dirs.iter()
        .filter(|dir| !dir.is_empty())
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
    let shared = Arc::new(Mutex::new(Folders::default()));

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
            if local.buf.len() >= 1 << 16 {
                local.flush();
            }
            WalkState::Continue
        })
    });
    let folders = Arc::try_unwrap(shared)
        .map_err(|_| io::Error::other("the walk did not finish"))?
        .into_inner()
        .map_err(|_| io::Error::other("a walker panicked"))?;
    let (pending, file) = PendingIndex::create(out)?;
    let mut file = io::BufWriter::with_capacity(1 << 20, file);
    let count = folders.write(&mut file)?;
    file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    std::fs::rename(&pending.0, out)?;
    Ok(count)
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

/// After so many bytes of names their folder is told again: a thread that starts
/// among them looks back for it.
const FOLDER_EVERY: usize = 16 << 10;

/// The names of the files in each folder, by its path.
#[derive(Default)]
pub struct Folders(BTreeMap<Box<[u8]>, Folder>);

#[derive(Default)]
struct Folder {
    /// Whether it is a path to find itself. A root of the walk is not.
    listed: bool,
    /// Each with a line break after it.
    names: Vec<u8>,
}

impl Folders {
    /// Takes in whole paths, each with a line break after it.
    pub fn add(&mut self, paths: &[u8]) {
        let mut rest = paths;
        while !rest.is_empty() {
            let end = memchr(b'\n', rest).unwrap_or(rest.len());
            let dir = &rest[..memrchr(b'/', &rest[..end]).map_or(0, |i| i + 1)];
            if !self.0.contains_key(dir) {
                self.0.insert(dir.into(), Folder::default());
            }
            let folder = self.0.get_mut(dir).unwrap();
            // A walk tells most files of a folder one after the other.
            while let Some(name) = rest.strip_prefix(dir) {
                let end = memchr(b'\n', name).map_or(name.len(), |i| i + 1);
                let (name, after) = name.split_at(end);
                if name.contains(&b'/') {
                    break;
                }
                match name {
                    b"" | b"\n" => folder.listed = true,
                    _ => folder.names.extend_from_slice(name),
                }
                rest = after;
                if rest.is_empty() {
                    break;
                }
            }
        }
    }

    /// Writes them as an index: the number of paths.
    pub fn write(&self, out: &mut impl Write) -> io::Result<usize> {
        let mut count = 0;
        for (path, folder) in &self.0 {
            // A file starts with its folder where that is not a line itself.
            out.write_all(path)?;
            if folder.listed {
                out.write_all(b"\n")?;
            }
            let mut names = &folder.names[..];
            while let Some(end) = names.get(FOLDER_EVERY..).and_then(|n| memchr(b'\n', n)) {
                let (told, rest) = names.split_at(FOLDER_EVERY + end + 1);
                out.write_all(told)?;
                if !rest.is_empty() {
                    out.write_all(path)?;
                }
                names = rest;
            }
            out.write_all(names)?;
            count += usize::from(folder.listed) + memchr_iter(b'\n', &folder.names).count();
        }
        Ok(count)
    }
}

/// One walker thread's paths, handed on in large pieces.
struct Local {
    buf: Vec<u8>,
    shared: Arc<Mutex<Folders>>,
}

impl Local {
    fn flush(&mut self) {
        if let Ok(mut folders) = self.shared.lock() {
            folders.add(&self.buf);
        }
        self.buf.clear();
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

    /// What an index lists, as whole paths in order.
    fn paths(index: &str) -> Vec<String> {
        let (mut folder, mut paths) = ("", Vec::new());
        for line in index.lines() {
            match line.rfind('/') {
                Some(end) => {
                    folder = &line[..=end];
                    paths.push(line.to_string());
                }
                None => paths.push(format!("{folder}{line}")),
            }
        }
        paths.sort();
        paths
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
        assert!(text.ends_with("/proj/src/\nmain.rs\n"), "{text}");
        let lines = paths(&text);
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
    fn a_folder_is_a_line_and_its_files_are_names() {
        let mut folders = Folders::default();
        folders.add(b"/h/b.txt\n/h/a/\n/h/a/two\n/h/a/\xff\n/h/a/c/deep\n/h/.rc\n");
        folders.add(b"/h/a/c/\n/h/empty/\n/h/a/three\n/h/ab\n");
        let mut index = Vec::new();
        assert_eq!(folders.write(&mut index).unwrap(), 10);
        // `/h/` itself was not told.
        let expected = b"/h/b.txt\n.rc\nab\n/h/a/\ntwo\n\xff\nthree\n/h/a/c/\ndeep\n/h/empty/\n";
        assert_eq!(index, expected);
    }

    #[test]
    fn a_root_in_another_and_names_with_line_breaks_are_indexed() {
        let root = std::env::temp_dir().join(format!("rn-index-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        tree(
            &root,
            &["top.txt", "in/one.txt", "in/a\nb/two.txt", "in/c\nd"],
        );
        let out = root.with_extension("out").join("files.idx");
        let config = config::Files {
            dirs: ["", "/in"]
                .map(|dir| format!("{}{dir}", root.display()))
                .into(),
            ..config::Files::default()
        };
        let count = build(&config, &out).unwrap();
        let listed = paths(&std::fs::read_to_string(&out).unwrap());
        // Both roots tell of it; a search does so once.
        let expected = ["/in/", "/in/one.txt", "/in/one.txt", "/top.txt"];
        assert_eq!(
            listed,
            expected.map(|path| format!("{}{path}", root.display()))
        );
        assert_eq!(count, 4);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(root.with_extension("out")).unwrap();
    }

    #[test]
    fn a_large_folder_is_told_again() {
        let mut folders = Folders::default();
        let name = |i| format!("photo {i:05}");
        folders.add(b"/h/big/\n");
        for i in 0..5000 {
            folders.add(format!("/h/big/{}\n/h/{}\n", name(i), name(i)).as_bytes());
        }
        let mut index = Vec::new();
        assert_eq!(folders.write(&mut index).unwrap(), 10_001);
        let index = String::from_utf8(index).unwrap();
        let listed = paths(&index);
        let whole = |dir: &str| (0..5000).map(|i| format!("{dir}{}", name(i))).collect();
        let (big, h): (Vec<String>, Vec<String>) = (whole("/h/big/"), whole("/h/"));
        assert_eq!(listed, [&["/h/big/".into()], &big[..], &h].concat());
        // A thread that starts anywhere has to look back this far for it.
        let names = index.split("\n/").map(str::len).max().unwrap();
        assert!(
            names < FOLDER_EVERY + 50,
            "{names} bytes without the folder"
        );
    }

    #[test]
    fn relative_dirs_are_in_the_home_directory() {
        let home = std::env::var("HOME").unwrap();
        let of = |dirs: &[&str]| roots(&dirs.iter().map(|d| d.to_string()).collect::<Vec<_>>());
        assert_eq!(
            of(&["~", ".", "", "/", "/no/such"]),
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
