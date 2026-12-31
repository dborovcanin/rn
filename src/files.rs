//! File search over the mapped index. A line of it is a whole path if it starts
//! with `/`, and otherwise the name of a file in the same folder as the line
//! before. Paths whose name matches the query rank above paths where only the
//! directories do. The index's pages are file-backed and clean, so the kernel
//! can drop them and they never reach swap; nothing of it is copied into the
//! heap. A query is matched by every core at once, each over a slice of the
//! file, after a byte prefilter that rejects most lines before any scoring.

use memchr::{memchr, memchr_iter, memchr2, memmem, memrchr};
use memmap2::Mmap;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Keep extra text matches for reranking with file times and history.
pub const CANDIDATES_PER_RESULT: usize = 4;
/// Counting every match leaves the other cores to searches.
const COUNT_THREADS: usize = 4;
/// So many bytes a thread searches before it asks again whether to stop.
const SHARE: usize = if cfg!(test) { 64 } else { 16 << 10 };
/// An index is searched by one thread for each of so many bytes.
const THREAD_BYTES: usize = 256 << 10;

/// One path a query found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Absolute, without the trailing `/` of a directory.
    pub path: String,
    pub is_dir: bool,
    /// The name matched the query, or is a whole word of it with the
    /// directories matching the rest: these rank first.
    pub name_match: bool,
    /// How closely the name matches, from `closeness`: the score is the
    /// same for `atom` and `atom-ui-data.jpg`.
    pub closeness: u8,
    pub score: u32,
}

/// How closely `name` matches a word of `query`, the closest, case aside:
/// 3 the whole name, 2 the name without its extension, 1 its start, 0 only
/// fuzzily.
pub fn closeness(name: &str, query: &str) -> u8 {
    query
        .split_whitespace()
        .map(|word| word_closeness(name, word))
        .max()
        .unwrap_or(0)
}

fn word_closeness(name: &str, query: &str) -> u8 {
    let starts = name.len() >= query.len()
        && name.is_char_boundary(query.len())
        && name[..query.len()].eq_ignore_ascii_case(query);
    match () {
        _ if query.is_empty() || !starts => 0,
        _ if name.len() == query.len() => 3,
        _ if name[query.len()..].starts_with('.') && !name[query.len() + 1..].contains('.') => 2,
        _ => 1,
    }
}

/// The index, mapped read-only. Empty when there is no index yet.
pub struct FileIndex {
    map: Option<Mmap>,
    /// Left out when matching directories: `$HOME/`, which every path in a
    /// home index starts with and whose letters would match any query.
    prefix: Vec<u8>,
    /// Mapped from the index file, not copied into anonymous memory: only
    /// then can its pages be let go and read back.
    from_file: bool,
}

/// `$HOME/`, or nothing without a home.
fn home_prefix() -> Vec<u8> {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => {
            let mut prefix = home.into_encoded_bytes();
            if !prefix.ends_with(b"/") {
                prefix.push(b'/');
            }
            prefix
        }
        _ => Vec::new(),
    }
}

impl FileIndex {
    pub fn open(path: &Path) -> Self {
        let map = std::fs::File::open(path).ok().and_then(|file| {
            // SAFETY: the index is replaced by rename, never written in
            // place, so the mapped file does not change under us.
            unsafe { Mmap::map(&file) }.ok()
        });
        if let Some(map) = &map {
            let _ = map.advise(memmap2::Advice::Random);
        }
        Self {
            map,
            prefix: home_prefix(),
            from_file: true,
        }
    }

    /// Leaves `prefix` out when matching directories, in place of `$HOME/`.
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.as_bytes().to_vec();
        self
    }

    /// An index of the lines in `bytes`, held in an anonymous mapping: for
    /// tests, and for matching a handful of paths with the same rules.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut map = memmap2::MmapMut::map_anon(bytes.len().max(1)).unwrap();
        map[..bytes.len()].copy_from_slice(bytes);
        let mut index = Self {
            map: Some(map.make_read_only().unwrap()),
            prefix: home_prefix(),
            from_file: false,
        };
        if bytes.is_empty() {
            index.map = None;
        }
        index
    }

    /// Lets go of the index pages this process holds. Every search reads
    /// the whole index, so after one all of it (31 MB for a home of 860k
    /// paths) counts as this process's memory, though it is clean page
    /// cache. The pages stay in the cache; the next search maps them again
    /// for a millisecond or two.
    pub fn release(&self) {
        if let Some(map) = self.map.as_ref().filter(|_| self.from_file) {
            // SAFETY: the mapping is read-only and backed by a file that is
            // replaced by rename, never written: dropping its pages loses
            // nothing, they are read back from the file when touched.
            let _ = unsafe { map.unchecked_advise(memmap2::UncheckedAdvice::DontNeed) };
        }
    }

    fn bytes(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }

    /// The number of paths.
    pub fn len(&self) -> usize {
        memchr_iter(b'\n', self.bytes()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes().is_empty()
    }

    /// The best `limit` paths for `query`, best first. `cancelled` is asked
    /// at every step; when it says yes the search stops and returns `None`.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<Vec<Hit>> {
        self.search_with(query, limit, cancelled, true)
    }

    /// `search`, with the prefilter turned off when `prefilter` is false:
    /// the results must be the same, which the fuzz target checks.
    #[doc(hidden)]
    pub fn search_with(
        &self,
        query: &str,
        limit: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
        prefilter: bool,
    ) -> Option<Vec<Hit>> {
        let bytes = self.bytes();
        if query.trim().is_empty() || bytes.is_empty() || limit == 0 {
            return Some(Vec::new());
        }
        if cancelled() {
            return None;
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let needles = if prefilter {
            needles(query)
        } else {
            Vec::new()
        };
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(bytes.len() / THREAD_BYTES + 1);
        let shares = Shares::new(bytes, &needles, &self.prefix, cancelled);
        let name_hits = AtomicUsize::new(0);
        let heaps: Vec<Option<(Heap, Heap)>> = std::thread::scope(|scope| {
            let search = || search_shares(&shares, query, &pattern, limit, &name_hits);
            let workers: Vec<_> = (0..threads).map(|_| scope.spawn(search)).collect();
            workers
                .into_iter()
                .map(|w| w.join().ok().flatten())
                .collect()
        });
        let mut all: Vec<Entry> = Vec::new();
        let mut qualified: Vec<Entry> = Vec::new();
        for heaps in heaps {
            let (best, whole) = heaps?;
            all.extend(best.into_iter().map(|Reverse(e)| e));
            qualified.extend(whole.into_iter().map(|Reverse(e)| e));
        }
        all.sort_by(|a, b| b.cmp(a));
        all.truncate(limit);
        // Many folders can share a name: they get at most half the places
        // that names matching the whole query would fill.
        let names = all.iter().filter(|e| e.0 == NAME).count();
        qualified.sort_by(|a, b| b.cmp(a));
        qualified.truncate(limit.div_ceil(2).max(limit - names));
        all.extend(qualified);
        all.sort_by(|a, b| b.cmp(a));
        all.truncate(limit);
        let mut hits = Vec::with_capacity(all.len());
        for (tier, _, _, at, last_whole, score) in all {
            if cancelled() {
                return None;
            }
            let line = line_at(bytes, at);
            let folder = match line.starts_with(b"/") {
                true => b"",
                false => folder(line_at(bytes, last_whole)),
            };
            let path = [folder, line.strip_suffix(b"/").unwrap_or(line)].concat();
            let path = String::from_utf8_lossy(&path).into_owned();
            let name = path.rsplit('/').next().unwrap_or_default();
            hits.push(Hit {
                closeness: closeness(name, query),
                path,
                is_dir: line.ends_with(b"/"),
                name_match: tier == NAME,
                score,
            });
        }
        Some(hits)
    }

    /// How many paths `query` finds in all: `search` skips those that cannot
    /// make its results. Slower, on few threads; `None` once cancelled. Adds
    /// what it finds to `found` on the way.
    pub fn count(
        &self,
        query: &str,
        found: &AtomicUsize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<usize> {
        let bytes = self.bytes();
        if query.trim().is_empty() || bytes.is_empty() {
            return Some(0);
        }
        if cancelled() {
            return None;
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let needles = needles(query);
        let threads = COUNT_THREADS.min(bytes.len() / THREAD_BYTES + 1);
        let shares = Shares::new(bytes, &needles, &self.prefix, cancelled);
        std::thread::scope(|scope| {
            let count = || count_shares(&shares, &pattern, found);
            let workers: Vec<_> = (0..threads).map(|_| scope.spawn(count)).collect();
            workers
                .into_iter()
                .map(|w| w.join().ok().flatten())
                .sum::<Option<usize>>()
        })
    }
}

/// A path found, with its times, ready to rank.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub hit: Hit,
    pub modified: Option<i64>,
    pub created: Option<i64>,
    pub executable: Option<FileId>,
}

/// Device and inode identify the same executable through links and aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId(u64, u64);

impl FileId {
    pub(crate) fn executable(meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        (meta.is_file() && meta.mode() & 0o111 != 0).then(|| Self(meta.dev(), meta.ino()))
    }
}

/// Scripts outside PATH stay documents. ELF executables can run anywhere.
fn program_id(path: &str, meta: &std::fs::Metadata) -> Option<FileId> {
    use std::io::Read;
    let id = FileId::executable(meta)?;
    let in_path = Path::new(path).parent().is_some_and(|dir| {
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d == dir))
    });
    let mut magic = [0; 4];
    (in_path
        || std::fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok_and(|()| magic == *b"\x7fELF"))
    .then_some(id)
}

/// `hits` with their modified and created times; paths that no longer exist
/// are dropped (the index is up to half an hour old). `None` once
/// `cancelled`, asked before each: a network mount can hold up any of them.
pub fn with_times(hits: Vec<Hit>, cancelled: &dyn Fn() -> bool) -> Option<Vec<Candidate>> {
    let secs = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
    };
    let candidate = |mut hit: Hit| {
        let meta = std::fs::symlink_metadata(&hit.path).ok()?;
        hit.is_dir |= meta.is_dir();
        let executable = if hit.is_dir {
            None
        } else if meta.is_symlink() {
            std::fs::metadata(&hit.path)
                .ok()
                .and_then(|target| program_id(&hit.path, &target))
        } else {
            program_id(&hit.path, &meta)
        };
        Some(Candidate {
            modified: secs(meta.modified()),
            created: secs(meta.created()),
            executable,
            hit,
        })
    };
    let mut found = Vec::with_capacity(hits.len());
    for hit in hits {
        if cancelled() {
            return None;
        }
        found.extend(candidate(hit));
    }
    Some(found)
}

/// What each folder level a path goes down weighs on its score: the match
/// score barely tells `~/job/atom` from deep in a project's tree.
const DEEPER: f64 = 0.85;

/// A match `score` weighted up for a name the query matches closely
/// (`closeness`) and down for each folder level of its path (`DEEPER`). The
/// index picks its candidates by it too, so that a close match is not
/// dropped for a long path before it is ranked.
fn weighted(score: u32, closeness: u8, depth: usize) -> f64 {
    let close = [1.0, 1.15, 1.3, 1.5][closeness.min(3) as usize];
    score as f64 * close * DEEPER.powi(depth as i32)
}

/// How many folder levels `path` goes down.
fn depth(path: &[u8]) -> usize {
    memchr_iter(b'/', path).count()
}

/// The best `limit` of `candidates`: name matches first, then by match
/// score times `1 + boost`, the boost from use (`uses` gives a path's use
/// signals) and from the times, and `weighted`. Duplicate paths count once.
pub fn rank(
    mut candidates: Vec<Candidate>,
    uses: impl Fn(&str) -> crate::rank::Signals,
    now: i64,
    limit: usize,
) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|c| seen.insert(c.hit.path.clone()));
    let mut scored: Vec<(bool, f64, usize, Candidate)> = candidates
        .into_iter()
        .map(|c| {
            let signals = crate::rank::Signals {
                modified: c.modified,
                created: c.created,
                ..uses(&c.hit.path)
            };
            let boost = crate::rank::boost(&signals, crate::rank::Weights::FILES, now);
            let len = c.hit.path.len();
            let weight = weighted(c.hit.score, c.hit.closeness, depth(c.hit.path.as_bytes()));
            let score = weight * (1.0 + boost);
            (c.hit.name_match, score, len, c)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));
    scored.truncate(limit);
    scored.into_iter().map(|(_, _, _, c)| c).collect()
}

/// Most recently picked paths still present, with a stable order for ties.
pub fn recent(mut paths: Vec<(i64, String)>, limit: usize) -> Vec<Candidate> {
    paths.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    paths
        .into_iter()
        .filter_map(|(_, path)| {
            let meta = std::fs::metadata(&path).ok()?;
            Some(Candidate {
                executable: program_id(&path, &meta),
                hit: Hit {
                    path,
                    is_dir: meta.is_dir(),
                    name_match: false,
                    closeness: 0,
                    score: 0,
                },
                modified: None,
                created: None,
            })
        })
        .take(limit)
        .collect()
}

/// Include previously opened paths even when the index left them outside
/// the text-match limit, then apply the same ranking to both sets. The best
/// `limit`, and how many there were; `None` once `cancelled`.
pub fn rank_with_history(
    mut candidates: Vec<Candidate>,
    query: &str,
    history: &crate::frecency::Frecency,
    now: i64,
    limit: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<(Vec<Candidate>, usize)> {
    let picked = history.keys_with("file:").map(|(key, _)| &key[5..]);
    let picked = match_paths(query, picked, cancelled)?;
    candidates.extend(with_times(picked, cancelled)?);
    let mut ranked = rank(
        candidates,
        |path| history.signals(&format!("file:{path}")),
        now,
        usize::MAX,
    );
    let found = ranked.len();
    ranked.truncate(limit);
    Some((ranked, found))
}

/// Which of `paths` match `query`, by the same rules as the index: for the
/// files picked before, which may rank higher than the index alone finds.
/// `None` once `cancelled`.
pub fn match_paths<'a>(
    query: &str,
    paths: impl Iterator<Item = &'a str>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<Hit>> {
    let mut text = String::new();
    for path in paths.filter(|p| !p.contains('\n')) {
        text.push_str(path);
        text.push('\n');
    }
    let index = FileIndex::from_bytes(text.as_bytes());
    index.search(query, usize::MAX >> 1, cancelled)
}

/// Tier (the name matches, or only the directories), `weighted` score (in
/// 1/1024ths), then shorter first (as `Reverse` length), then position:
/// the order of results. Last, where the last whole path is, and the match score.
type Entry = (u8, u32, Reverse<u32>, usize, usize, u32);
const NAME: u8 = 1;
const PATH: u8 = 0;
/// The best entries so far, the worst on top so it can be dropped.
type Heap = BinaryHeap<Reverse<Entry>>;

/// The line that starts `at`.
fn line_at(bytes: &[u8], at: usize) -> &[u8] {
    let line = &bytes[at..];
    &line[..memchr(b'\n', line).unwrap_or(line.len())]
}

/// The folder of a whole path, or that it is, with its `/`.
fn folder(path: &[u8]) -> &[u8] {
    &path[..memrchr(b'/', path).map_or(0, |i| i + 1)]
}

/// An index as threads search it, a share after the other. Were each given an
/// equal part, one with a folder that matches would keep the others waiting.
struct Shares<'a> {
    bytes: &'a [u8],
    needles: &'a [Vec<u8>],
    /// Left out when matching directories.
    prefix: &'a [u8],
    cancelled: &'a (dyn Fn() -> bool + Sync),
    taken: AtomicUsize,
}

impl<'a> Shares<'a> {
    fn new(
        bytes: &'a [u8],
        needles: &'a [Vec<u8>],
        prefix: &'a [u8],
        cancelled: &'a (dyn Fn() -> bool + Sync),
    ) -> Self {
        Self {
            bytes,
            needles,
            prefix,
            cancelled,
            taken: AtomicUsize::new(0),
        }
    }

    /// Where the first line from `at` on starts.
    fn line_from(&self, at: usize) -> usize {
        let len = self.bytes.len();
        match at {
            0 => 0,
            _ if at >= len => len,
            _ => memchr(b'\n', &self.bytes[at - 1..]).map_or(len, |i| at + i),
        }
    }

    /// The next share to search: its lines' start and end. `None` when there is
    /// no more, `Some(None)` when it is cancelled.
    fn take(&self) -> Option<Option<(usize, usize)>> {
        loop {
            if (self.cancelled)() {
                return Some(None);
            }
            let at = self.taken.fetch_add(1, Ordering::Relaxed) * SHARE;
            if at >= self.bytes.len() {
                return None;
            }
            let (start, end) = (self.line_from(at), self.line_from(at + SHARE));
            // A line can be longer than a share.
            if start < end {
                return Some(Some((start, end)));
            }
        }
    }
}

/// A line of the index, and what its folder means for a search: told once for
/// all the names in it.
struct Place<'a> {
    shares: &'a Shares<'a>,
    at: usize,
    line: &'a [u8],
    /// Where the last whole path starts, and its folder.
    last_whole: usize,
    folder: &'a [u8],
    /// What the folder does not have of each needle, once a name asked, and
    /// whether that is less for any, or could be for the matcher.
    left: Vec<&'a [u8]>,
    helps: bool,
    accents: bool,
    /// The path that the matcher sees.
    path: Vec<u8>,
}

impl<'a> Place<'a> {
    /// Where a line starts, which can be a name in a folder told before.
    fn new(shares: &'a Shares<'a>, start: usize) -> Self {
        let last_whole = memmem::rfind(&shares.bytes[..start], b"\n/").map_or(0, |i| i + 1);
        Self {
            shares,
            at: start,
            line: b"",
            last_whole,
            folder: folder(line_at(shares.bytes, last_whole)),
            left: Vec::new(),
            helps: false,
            accents: false,
            path: Vec::new(),
        }
    }

    /// Goes on to the line that starts `at` and ends at `end`.
    fn go(&mut self, at: usize, end: usize) {
        (self.at, self.line) = (at, &self.shares.bytes[at..end]);
        if self.is_whole() {
            (self.last_whole, self.folder) = (at, folder(self.line));
            self.left.clear();
        }
    }

    fn is_whole(&self) -> bool {
        self.line.starts_with(b"/")
    }

    /// The line's own name.
    fn name(&self) -> &'a [u8] {
        if !self.is_whole() {
            return self.line;
        }
        let path = self.line.strip_suffix(b"/").unwrap_or(self.line);
        &path[folder(path).len()..]
    }

    fn len(&self) -> usize {
        match self.is_whole() {
            true => self.line.len(),
            false => self.folder.len() + self.line.len(),
        }
    }

    fn depth(&self) -> usize {
        // A folder is not in itself.
        depth(self.folder) - usize::from(self.is_whole() && self.line.ends_with(b"/"))
    }

    /// The whole path for the matcher; `None` when the prefilter tells that it
    /// does not match, or it is no text. `likely` is what it told of the name.
    fn path(&mut self, likely: bool) -> Option<&str> {
        let Shares {
            needles, prefix, ..
        } = *self.shares;
        let own = |path: &'a [u8]| path.strip_prefix(prefix).unwrap_or(path);
        if self.is_whole() {
            let path = own(self.line);
            let likely = likely || needles_in(path, needles);
            return std::str::from_utf8(path).ok().filter(|_| likely);
        }
        let folder = own(self.folder);
        if !likely {
            if self.left.is_empty() {
                let left = needles.iter().map(|n| after_subsequence(folder, n));
                self.left.extend(left);
                let mut both = self.left.iter().zip(needles);
                self.helps = both.any(|(left, needle)| left.len() < needle.len());
                self.accents = !folder.is_ascii();
            }
            let has_all = || self.left.iter().all(|n| has_subsequence(self.line, n));
            if !self.accents && !(self.helps && has_all()) {
                return None;
            }
        }
        self.path.clear();
        self.path.extend_from_slice(folder);
        self.path.extend_from_slice(self.line);
        std::str::from_utf8(&self.path).ok()
    }
}

/// Searches what `shares` it gets. `name_hits` counts name matches over all
/// threads: once it reaches `limit`, no thread needs to score directory-only
/// matches, which could not make the results. Returns the best entries and,
/// apart from them, the names that are a whole word of the query and match it
/// only with their directories.
fn search_shares(
    shares: &Shares,
    query: &str,
    pattern: &Pattern,
    limit: usize,
    name_hits: &AtomicUsize,
) -> Option<(Heap, Heap)> {
    let words: Vec<&[u8]> = query.split_whitespace().map(str::as_bytes).collect();
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut indices = Vec::new();
    // Letters picked one by one out of a long name or path ("slate" across
    // "@babel-plugin-proposal-private-property…") are noise.
    let mut score = |text: &str| {
        let text = crate::rank::matchable(text, &mut buf);
        crate::rank::tight_score(pattern, text, &mut matcher, &mut indices)
    };
    let mut heap = Heap::with_capacity(limit.min(4096) + 1);
    let mut qualified = Heap::new();
    let keep = |heap: &mut Heap, place: &Place, tier: u8, score: u32, close: u8| {
        let weight = (weighted(score, close, place.depth()) * 1024.0) as u32;
        let len = Reverse(place.len() as u32);
        let entry = (tier, weight, len, place.at, place.last_whole, score);
        if heap.len() < limit {
            heap.push(Reverse(entry));
        } else if heap.peek().is_some_and(|Reverse(worst)| entry > *worst) {
            heap.pop();
            heap.push(Reverse(entry));
        }
    };
    while let Some(share) = shares.take() {
        let (start, end) = share?;
        let mut place = Place::new(shares, start);
        let mut line_start = start;
        for nl in memchr_iter(b'\n', &shares.bytes[start..end]) {
            place.go(line_start, start + nl);
            line_start = start + nl + 1;
            let name = place.name();
            let likely = needles_in(name, shares.needles);
            if likely
                && let Ok(text) = std::str::from_utf8(name)
                && let Some(score) = score(text)
            {
                name_hits.fetch_add(1, Ordering::Relaxed);
                keep(&mut heap, &place, NAME, score, closeness(text, query));
                continue;
            }
            // In "projects rn", the parent can supply "projects" while "rn" is
            // the whole name. Such names count even when there are already
            // enough that match the full query. Until then every line gets
            // here, and the prefilter drops most of them for less.
            let is_word = || words.len() > 1 && words.iter().any(|w| name.eq_ignore_ascii_case(w));
            if name_hits.load(Ordering::Relaxed) >= limit && !is_word() {
                continue;
            }
            if let Some(score) = place.path(likely).and_then(&mut score) {
                let (heap, tier) = if is_word() {
                    (&mut qualified, NAME)
                } else {
                    (&mut heap, PATH)
                };
                let close = std::str::from_utf8(name).map_or(0, |name| closeness(name, query));
                keep(heap, &place, tier, score, close);
            }
        }
    }
    Some((heap, qualified))
}

/// How many lines of the `shares` it gets match as in `search_shares`: by name,
/// or with their directories. `found` grows by them along the way.
fn count_shares(shares: &Shares, pattern: &Pattern, found: &AtomicUsize) -> Option<usize> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut indices = Vec::new();
    let mut matches = |text: &str| {
        let text = crate::rank::matchable(text, &mut buf);
        crate::rank::tight_score(pattern, text, &mut matcher, &mut indices).is_some()
    };
    let mut all = 0;
    while let Some(share) = shares.take() {
        let (start, end) = share?;
        let mut place = Place::new(shares, start);
        let (mut line_start, mut count) = (start, 0);
        for nl in memchr_iter(b'\n', &shares.bytes[start..end]) {
            place.go(line_start, start + nl);
            line_start = start + nl + 1;
            let name = place.name();
            let likely = needles_in(name, shares.needles);
            if likely && std::str::from_utf8(name).is_ok_and(&mut matches)
                || place.path(likely).is_some_and(&mut matches)
            {
                count += 1;
            }
        }
        found.fetch_add(count, Ordering::Relaxed);
        all += count;
    }
    Some(all)
}

/// Lowercase ASCII words of the query that every match must contain in
/// order. Words the matcher treats specially (negations, and words with
/// non-ASCII letters, which normalisation may match differently) are left
/// to the matcher.
fn needles(query: &str) -> Vec<Vec<u8>> {
    if query.contains('\\') {
        // Escapes (`foo\ bar` is one word) are the matcher's business.
        return Vec::new();
    }
    // Split and trimmed the way nucleo's `Pattern::parse` does: words are
    // separated by spaces only, other whitespace is part of a word.
    query
        .split(' ')
        .filter(|w| !w.starts_with('!'))
        .map(|w| {
            let w = w.strip_prefix(['^', '\'']).unwrap_or(w);
            w.strip_suffix('$').unwrap_or(w)
        })
        .filter(|w| !w.is_empty() && w.is_ascii())
        .map(|w| w.to_ascii_lowercase().into_bytes())
        .collect()
}

/// Whether the prefilter lets `text` through. What is not ASCII goes to the
/// matcher regardless: it folds accents, which bytes do not tell.
fn needles_in(text: &[u8], needles: &[Vec<u8>]) -> bool {
    needles.iter().all(|n| has_subsequence(text, n)) || !text.is_ascii()
}

/// Whether `needle` (lowercase) appears in `hay` in order, ignoring ASCII
/// case.
pub fn has_subsequence(hay: &[u8], needle: &[u8]) -> bool {
    after_subsequence(hay, needle).is_empty()
}

/// What of `needle` is left after as much of it as appears in `hay`: that has
/// to be in what comes after `hay`.
fn after_subsequence<'n>(hay: &[u8], needle: &'n [u8]) -> &'n [u8] {
    let mut at = 0;
    for (i, &c) in needle.iter().enumerate() {
        let rest = &hay[at..];
        let found = if c.is_ascii_lowercase() {
            memchr2(c, c.to_ascii_uppercase(), rest)
        } else {
            memchr(c, rest)
        };
        match found {
            Some(found) => at += found + 1,
            None => return &needle[i..],
        }
    }
    b""
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> bool {
        false
    }

    fn index(paths: &[&str]) -> FileIndex {
        let mut text = paths.join("\n");
        text.push('\n');
        FileIndex::from_bytes(text.as_bytes())
    }

    fn found(index: &FileIndex, query: &str) -> Vec<String> {
        index
            .search(query, 10, &never)
            .unwrap()
            .into_iter()
            .map(|h| h.path)
            .collect()
    }

    #[test]
    fn matches_in_the_name_rank_above_matches_in_the_dirs() {
        let index = index(&[
            "/home/u/report/notes.txt",
            "/home/u/docs/report.md",
            "/home/u/src/main.rs",
        ]);
        assert_eq!(
            found(&index, "report"),
            ["/home/u/docs/report.md", "/home/u/report/notes.txt"]
        );
        assert_eq!(found(&index, "MAIN"), ["/home/u/src/main.rs"]);
        assert!(found(&index, "zzz").is_empty());
    }

    #[test]
    fn directories_are_marked_and_lose_their_slash() {
        let index = index(&["/home/u/Projects/", "/home/u/Projects/rn/"]);
        let hits = index.search("projects", 10, &never).unwrap();
        assert_eq!(hits[0].path, "/home/u/Projects");
        assert!(hits[0].is_dir);
    }

    #[test]
    fn a_directory_qualified_name_competes_with_generated_names() {
        let index = index(&[
            "/home/u/.claude/projects/-home-u-Projects-rn/",
            "/home/u/.local/state/nvim/sessions/%home%u%Projects%rn.vim",
            "/home/u/Projects/rn/",
            "/home/u/Projects/rn/notes.txt",
        ]);
        for query in ["projects rn", "rn projects"] {
            let hits = index.search(query, 1, &never).unwrap();
            assert_eq!(hits[0].path, "/home/u/Projects/rn");
            assert!(hits[0].name_match);
            let all = index.search(query, 10, &never).unwrap();
            assert!(
                !all.iter()
                    .find(|h| h.path.ends_with("notes.txt"))
                    .unwrap()
                    .name_match
            );
        }
    }

    #[test]
    fn partial_names_do_not_push_out_a_full_name_match() {
        let full = "/home/u/work/app/src/server/lib/node-index.ts";
        // The names start with a word of the query, or are one.
        for name in ["index.js", "index"] {
            let mut paths: Vec<String> = (0..500)
                .map(|i| format!("/home/u/node_modules/pkg{i}/{name}"))
                .collect();
            paths.push(full.into());
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            let hits = index(&paths).search("node index", 400, &never).unwrap();
            assert_eq!(hits.len(), 400);
            assert!(hits.iter().any(|h| h.path == full), "{name}");
        }
    }

    #[test]
    fn every_word_must_match() {
        let index = index(&["/a/rust/book.pdf", "/a/rust/notes.md", "/a/go/book.pdf"]);
        assert_eq!(found(&index, "rust book"), ["/a/rust/book.pdf"]);
    }

    #[test]
    fn empty_index_and_query_find_nothing() {
        assert!(found(&FileIndex::from_bytes(b""), "x").is_empty());
        assert!(found(&index(&["/a"]), "  ").is_empty());
    }

    #[test]
    fn the_count_is_every_match_past_the_limit() {
        let mut paths: Vec<String> = (0..500)
            .map(|i| format!("/home/u/a/report{i}.md"))
            .collect();
        paths.extend((0..300).map(|i| format!("/home/u/reports/x{i}/")));
        paths.extend(["/home/u/é/Žreport".into(), "/home/u/projects/rn/".into()]);
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let index = index(&refs);
        let found = AtomicUsize::new(0);
        assert_eq!(index.count("report", &found, &never), Some(801));
        assert_eq!(found.into_inner(), 801);
        let count = |query, cancelled| index.count(query, &AtomicUsize::new(0), cancelled);
        for query in [
            "report",
            "reports x1",
            "projects rn",
            "ž",
            "!report",
            "zzz",
            " ",
        ] {
            let all = index.search(query, 10_000, &never).unwrap().len();
            assert_eq!(count(query, &never), Some(all), "{query:?}");
        }
        assert_eq!(count("report", &|| true), None);
    }

    #[test]
    fn cancelling_stops_the_search() {
        let paths: Vec<String> = (0..100_000).map(|i| format!("/x/file{i}")).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        assert!(index(&refs).search("file", 10, &|| true).is_none());
    }

    #[test]
    fn a_search_stops_as_soon_as_it_is_too_old() {
        let text: String = (0..500)
            .map(|i| format!("/home/u/report{i}.md\n"))
            .collect();
        let index = FileIndex::from_bytes(text.as_bytes());
        let found = AtomicUsize::new(0);
        type Run<'a> = &'a dyn Fn(&(dyn Fn() -> bool + Sync)) -> bool;
        let search: Run = &|stale| index.search("report", 50, stale).is_some();
        let count: Run = &|stale| index.count("report", &found, stale).is_some();
        for (run, least) in [(search, 150), (count, 100)] {
            // Asked before it starts, at every piece and for every result.
            let asked = AtomicUsize::new(0);
            assert!(run(&|| asked.fetch_add(1, Ordering::Relaxed) == usize::MAX));
            let all = asked.into_inner();
            assert!(all > least, "asked {all} times");
            for last in [0, 1, all / 2, all - 1] {
                let asked = AtomicUsize::new(0);
                assert!(!run(&|| asked.fetch_add(1, Ordering::Relaxed) >= last));
                assert_eq!(asked.into_inner(), last + 1, "goes on after {last}");
            }
        }
    }

    /// Every line of `text` as a whole path.
    fn written_out(text: &str) -> String {
        let (mut folder, mut whole) = ("", String::new());
        for line in text.lines() {
            if line.starts_with('/') {
                folder = &line[..=line.rfind('/').unwrap()];
                whole += &format!("{line}\n");
            } else {
                whole += &format!("{folder}{line}\n");
            }
        }
        whole
    }

    #[test]
    fn names_under_their_folder_are_found_as_whole_paths() {
        let mut text = String::from("alone.md\n/h/.bashrc\n.profile\nreport\n/h/Žurke/2026/\n");
        for i in 0..300 {
            text += &format!("report {i}.md\nŽurka-{i}\n");
            if i % 40 == 0 {
                text += &format!("/h/projects{i}/deep/rn/\nrn\nREADME\n/srv/é{i}/rn/\n");
            }
        }
        let whole = written_out(&text);
        assert!(
            whole.starts_with("alone.md\n/h/.bashrc\n/h/.profile\n/h/report\n/h/Žurke/2026/\n")
        );
        let index = |text: &str| FileIndex::from_bytes(text.as_bytes()).with_prefix("/h/");
        let (short, whole) = (index(&text), index(&whole));
        assert_eq!(short.len(), whole.len());
        for query in [
            "report",
            "rep 7",
            "projects rn",
            "zurke 2026 report",
            "deep readme",
            "srv",
            "bashrc",
            "h",
            "Ž",
            "rn",
            "é",
            "^h",
            "md$",
            "!md",
            "profile",
            "alone",
            "26rep",
        ] {
            for limit in [1, 7, 1000] {
                let hits = short.search(query, limit, &never).unwrap();
                assert_eq!(hits, whole.search(query, limit, &never).unwrap(), "{query}");
                let all = short.search_with(query, limit, &never, false).unwrap();
                assert_eq!(hits, all, "{query} without the prefilter");
            }
            let count = |index: &FileIndex| index.count(query, &AtomicUsize::new(0), &never);
            assert_eq!(count(&short), count(&whole), "{query}");
        }
    }

    #[test]
    fn a_thread_can_start_inside_a_folder() {
        let text = b"a\n/b/\nc\n/d/e\nf\ng\n";
        let shares = Shares::new(text, &[], b"", &never);
        let starts = [0, 2, 6, 8, 13, 15];
        let folders = starts.map(|at| {
            let mut place = Place::new(&shares, at);
            place.go(at, at + line_at(text, at).len());
            [place.folder, place.name()].concat()
        });
        let expected = ["a", "/b/b", "/b/c", "/d/e", "/d/f", "/d/g"];
        assert_eq!(folders, expected.map(|path| path.as_bytes().to_vec()));
    }

    #[test]
    fn shares_cover_every_line_once() {
        let long = "x".repeat(5 * SHARE);
        let text: String = (0..200)
            .map(|i| match i % 50 {
                49 => format!("{long}\n"),
                _ => format!("{}\n", "y".repeat(i % 7)),
            })
            .collect();
        for text in [text.as_str(), &text[..text.len() - 1], "a", ""] {
            let shares = Shares::new(text.as_bytes(), &[], b"", &never);
            let mut at = 0;
            while let Some((start, end)) = shares.take().map(Option::unwrap) {
                assert_eq!(start, at);
                assert!(end == text.len() || text.as_bytes()[end - 1] == b'\n');
                at = end;
            }
            assert_eq!(at, text.len());
        }
    }

    #[test]
    fn prefilter_agrees_with_the_matcher_on_odd_queries() {
        // Found by the file_search fuzz target.
        let index = FileIndex::from_bytes(
            "\u{1}-\n\r\n/a/b&c\n/x/Résumé.pdf\n/a b/c\n/x/Šifra.txt\n".as_bytes(),
        );
        for query in [
            "!\n&", "!4", "resume", "^/a", "c$", "'b&", "a\\ b", "!x", "\t",
        ] {
            assert_eq!(
                index.search_with(query, 10, &never, true),
                index.search_with(query, 10, &never, false),
                "{query:?}"
            );
        }
        assert_eq!(found(&index, "resume"), ["/x/Résumé.pdf"]);
        assert_eq!(found(&index, "sifra"), ["/x/Šifra.txt"]);
    }

    #[test]
    fn letters_picked_across_a_long_name_do_not_match() {
        let index = index(&[
            "/home/u/cache/@babel-plugin-proposal-private-property-placeholder-for.zip",
            "/home/u/Projects/slate/",
            "/home/u/Projects/slate/slate.pen",
        ]);
        assert_eq!(
            found(&index, "slate project"),
            ["/home/u/Projects/slate", "/home/u/Projects/slate/slate.pen"]
        );
    }

    #[test]
    fn a_close_shallow_match_is_not_cut_for_its_long_path() {
        let mut paths: Vec<String> = (0..50).map(|i| format!("/a/b/c/d/atomic{i}")).collect();
        paths.push("/home/someone-with-a-long-name/atom/".into());
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let index = index(&paths);
        let hits = index.search("atom", 5, &never).unwrap();
        assert_eq!(hits[0].path, "/home/someone-with-a-long-name/atom");
    }

    #[test]
    fn closeness_tells_whole_names_from_starts() {
        assert_eq!(closeness("atom", "atom"), 3);
        assert_eq!(closeness("Atom", " atom "), 3);
        assert_eq!(closeness("atom.html", "atom"), 2);
        assert_eq!(closeness("atom.tar.gz", "atom"), 1);
        assert_eq!(closeness("atomic", "atom"), 1);
        assert_eq!(closeness("my-atom", "atom"), 0);
        assert_eq!(closeness("é", "e"), 0);
        assert_eq!(closeness("atom", ""), 0);
        assert_eq!(closeness("slate", "slate projects"), 3);
    }

    #[test]
    fn a_close_shallow_name_beats_recent_deep_ones() {
        let now = 1_000_000_000;
        let c = |path: &str, age_days: i64| {
            let name = path.rsplit('/').next().unwrap();
            Candidate {
                hit: Hit {
                    path: path.into(),
                    is_dir: true,
                    name_match: true,
                    closeness: closeness(name, "atom"),
                    score: 109,
                },
                modified: Some(now - age_days * 86_400),
                created: Some(now - age_days * 86_400),
                executable: None,
            }
        };
        let order: Vec<String> = rank(
            vec![
                c("/home/u/job/atom/mg/img/atom-ui-data.jpg", 2),
                c("/home/u/job/atom/crates/atom-core", 2),
                c("/home/u/job/atomic/templates/forum/atom", 30),
                c("/home/u/job/atom", 60),
            ],
            |_| Default::default(),
            now,
            10,
        )
        .into_iter()
        .map(|c| c.hit.path)
        .collect();
        assert_eq!(order[0], "/home/u/job/atom");
        assert_eq!(order[3], "/home/u/job/atom/mg/img/atom-ui-data.jpg");
    }

    #[test]
    fn use_and_recent_edits_lift_similar_matches() {
        let hit = |path: &str, score| Hit {
            path: path.into(),
            is_dir: false,
            name_match: true,
            closeness: 0,
            score,
        };
        let now = 1_000_000_000;
        let candidates = vec![
            Candidate {
                hit: hit("/a/report-old.md", 100),
                modified: Some(now - 400 * 86_400),
                created: None,
                executable: None,
            },
            Candidate {
                hit: hit("/a/report-new.md", 95),
                modified: Some(now - 3600),
                created: None,
                executable: None,
            },
            Candidate {
                hit: hit("/a/report-used.md", 90),
                modified: None,
                created: None,
                executable: None,
            },
            Candidate {
                hit: hit("/a/report.md", 300),
                modified: None,
                created: None,
                executable: None,
            },
        ];
        let uses = |path: &str| crate::rank::Signals {
            uses: if path.ends_with("used.md") { 20 } else { 0 },
            last_used: now,
            ..Default::default()
        };
        let order: Vec<String> = rank(candidates, uses, now, 10)
            .into_iter()
            .map(|c| c.hit.path)
            .collect();
        // The far better match first; then use, then a recent edit, beat a
        // slightly better score.
        assert_eq!(
            order,
            [
                "/a/report.md",
                "/a/report-used.md",
                "/a/report-new.md",
                "/a/report-old.md"
            ]
        );
    }

    #[test]
    fn name_matches_stay_above_directory_matches_whatever_the_boost() {
        let c = |path: &str, name_match, score| Candidate {
            hit: Hit {
                path: path.into(),
                is_dir: false,
                name_match,
                closeness: 0,
                score,
            },
            modified: None,
            created: None,
            executable: None,
        };
        let uses = |path: &str| crate::rank::Signals {
            uses: if path == "/report/x" { 100 } else { 0 },
            last_used: 0,
            ..Default::default()
        };
        let order: Vec<String> = rank(
            vec![c("/report/x", false, 500), c("/a/report", true, 100)],
            uses,
            0,
            10,
        )
        .into_iter()
        .map(|c| c.hit.path)
        .collect();
        assert_eq!(order, ["/a/report", "/report/x"]);
    }

    #[test]
    fn recent_skips_missing_paths_before_limiting_and_keeps_folders() {
        let here = env!("CARGO_MANIFEST_DIR");
        let paths = vec![
            (1, format!("{here}/README.md")),
            (3, here.into()),
            (4, format!("{here}/Cargo.toml/missing")),
            (2, format!("{here}/Cargo.toml")),
        ];
        let rows = recent(paths, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].hit.path, here);
        assert!(rows[0].hit.is_dir);
        assert_eq!(rows[1].hit.path, format!("{here}/Cargo.toml"));
        assert!(!rows[1].hit.is_dir);
    }

    #[test]
    fn picked_paths_match_like_the_index_and_vanished_files_drop() {
        let go_on = || false;
        let paths = ["/a/report.md", "/b/notes.txt"];
        let found = match_paths("rep", paths.into_iter(), &go_on).unwrap();
        assert_eq!(found.len(), 1);
        let kept = with_times(found, &go_on).unwrap();
        assert!(kept.is_empty(), "/a/report.md does not exist");
        let here = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        let found = match_paths("cargo", [here.as_str()].into_iter(), &go_on).unwrap();
        // Asked before each file, not only at the start.
        let asked = std::cell::Cell::new(0);
        let twice = vec![found[0].clone(), found[0].clone()];
        let stopped = with_times(twice, &|| asked.replace(asked.get() + 1) == 1);
        assert!(stopped.is_none());
        assert!(with_times(found, &go_on).unwrap()[0].modified.is_some());
    }

    #[test]
    fn released_pages_read_back_and_copies_are_kept() {
        let file = std::env::temp_dir().join(format!("rn-release-{}.idx", std::process::id()));
        std::fs::write(&file, "/a/report.md\n/b/notes.txt\n").unwrap();
        let index = FileIndex::open(&file);
        let found = |index: &FileIndex| index.search("notes", 5, &|| false).unwrap().len();
        assert_eq!(found(&index), 1);
        index.release();
        assert_eq!(found(&index), 1, "read back from the file");
        let copy = FileIndex::from_bytes(b"/a/report.md\n");
        copy.release();
        assert_eq!(
            copy.search("report", 5, &|| false).unwrap().len(),
            1,
            "a copy is never dropped"
        );
        std::fs::remove_file(file).unwrap();
    }

    /// Resident kB of this process's mapping of `file`, from smaps.
    fn resident_kb(file: &std::path::Path) -> u64 {
        let smaps = std::fs::read_to_string("/proc/self/smaps").unwrap();
        let name = file.to_string_lossy();
        let mut inside = false;
        let mut kb = 0;
        for line in smaps.lines() {
            if line.contains('-') && line.split_whitespace().nth(1).is_some_and(|p| p.len() == 4) {
                inside = line.ends_with(name.as_ref());
            } else if inside && let Some(rest) = line.strip_prefix("Rss:") {
                kb += rest
                    .trim()
                    .trim_end_matches(" kB")
                    .parse::<u64>()
                    .unwrap_or(0);
            }
        }
        kb
    }

    #[test]
    fn a_search_leaves_no_index_pages_behind_once_released() {
        let file = std::env::temp_dir().join(format!("rn-resident-{}.idx", std::process::id()));
        let text: String = (0..100_000)
            .map(|i| format!("/home/u/dir{}/file{i}.txt\n", i % 97))
            .collect();
        std::fs::write(&file, text).unwrap();
        let index = FileIndex::open(&file);
        index.search("file9", 10, &|| false).unwrap();
        assert!(resident_kb(&file) > 1000, "a search reads the whole index");
        index.release();
        assert_eq!(resident_kb(&file), 0);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn the_home_prefix_does_not_match() {
        let index = FileIndex::from_bytes(b"/home/user/a/Cargo.toml\n/home/user/notes/x.md\n")
            .with_prefix("/home/user/");
        let found = |q: &str| -> Vec<String> {
            index
                .search(q, 10, &|| false)
                .unwrap()
                .into_iter()
                .map(|h| h.path)
                .collect()
        };
        assert!(
            found("user").is_empty(),
            "the letters of the home do not count"
        );
        assert_eq!(found("notes"), ["/home/user/notes/x.md"]);
    }

    #[test]
    fn only_executable_binaries_are_programs_outside_path() {
        let dir = std::env::temp_dir().join(format!("rn-programs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let elf = std::env::current_exe().unwrap();
        std::fs::copy(&elf, path("binary")).unwrap();
        std::os::unix::fs::symlink(path("binary"), path("link")).unwrap();
        crate::testing::write_script(Path::new(&path("script")), "#!/bin/sh\n");
        std::fs::write(path("plain"), b"\x7fELF").unwrap();
        let is_program = |path: &str| program_id(path, &std::fs::metadata(path).unwrap()).is_some();
        assert!(is_program(&path("binary")));
        assert!(is_program(&path("link")));
        assert!(!is_program(&path("script")));
        assert!(!is_program(&path("plain")));
        assert!(!is_program(&dir.to_string_lossy()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn subsequence_ignores_case() {
        assert!(has_subsequence(b"/Home/Report.MD", b"rpt"));
        assert!(!has_subsequence(b"/home/report", b"tr"));
        assert!(has_subsequence(b"anything", b""));
    }
}
