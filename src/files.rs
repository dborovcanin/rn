//! File search over the index. Paths whose name matches the query rank above
//! paths where only the directories do. Letters can match anywhere in a path,
//! so each query reads all of the index, a piece at a time: mapped, all of it
//! would count as this process's memory. A query is matched by every core at
//! once, each over a part of the file, after a byte prefilter that rejects
//! most lines before any scoring.

use memchr::{memchr, memchr_iter, memchr2, memrchr};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Keep extra text matches for reranking with file times and history.
pub const CANDIDATES_PER_RESULT: usize = 4;
/// Counting every match leaves the other cores to searches.
const COUNT_THREADS: usize = 4;
/// How much of the index a thread reads at a time.
const PIECE: usize = if cfg!(test) { 64 } else { 64 << 10 };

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

/// The lines of an index.
enum Lines {
    /// With its length. An index is replaced by rename, never written in
    /// place, so this stays as it was opened.
    File(File, usize),
    Bytes(Vec<u8>),
}

impl Lines {
    fn len(&self) -> usize {
        match self {
            Self::File(_, len) => *len,
            Self::Bytes(bytes) => bytes.len(),
        }
    }

    /// Calls `each` with every line from `start`, where one begins, to `end`,
    /// and where it is, until it returns `None` or it is `cancelled`, which is
    /// asked at every piece. What cannot be read is left out, as is a last line
    /// that does not end.
    fn each(
        &self,
        start: usize,
        end: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
        mut each: impl FnMut(usize, &[u8]) -> Option<()>,
    ) -> Option<()> {
        let mut at = start;
        let file = match self {
            Self::File(file, _) => file,
            Self::Bytes(bytes) => {
                while at < end {
                    if cancelled() {
                        return None;
                    }
                    let far = (at + PIECE).min(end);
                    let next = memchr(b'\n', &bytes[far - 1..end]).map_or(end, |i| far + i);
                    each_of(&bytes[at..next], at, &mut each)?;
                    at = next;
                }
                return Some(());
            }
        };
        let mut buf = vec![0; PIECE];
        // The line that the last piece cut off comes first in the next one.
        let mut kept = 0;
        while at + kept < end {
            if cancelled() {
                return None;
            }
            if kept == buf.len() {
                buf.resize(2 * kept, 0);
            }
            let wanted = buf.len().min(end - at);
            let filled = match file.read_at(&mut buf[kept..wanted], (at + kept) as u64) {
                Ok(0) => break,
                Ok(read) => kept + read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let whole = memrchr(b'\n', &buf[kept..filled]).map_or(0, |i| kept + i + 1);
            if whole > 0 {
                each_of(&buf[..whole], at, &mut each)?;
                buf.copy_within(whole..filled, 0);
            }
            (at, kept) = (at + whole, filled - whole);
        }
        Some(())
    }

    /// The end of the line that `at` is in.
    fn line_end(&self, at: usize) -> usize {
        let mut end = self.len();
        self.each(at, end, &|| false, |at, line| {
            end = at + line.len() + 1;
            None
        });
        end
    }

    /// `len` bytes from `start` on.
    fn at(&self, start: usize, len: usize) -> Option<Cow<'_, [u8]>> {
        match self {
            Self::File(file, _) => {
                let mut line = vec![0; len];
                file.read_exact_at(&mut line, start as u64).ok()?;
                Some(line.into())
            }
            Self::Bytes(bytes) => Some(bytes[start..start + len].into()),
        }
    }
}

/// Calls `each` with every line of `piece`, which starts `at`, as `Lines::each`
/// does.
fn each_of(
    piece: &[u8],
    at: usize,
    each: &mut impl FnMut(usize, &[u8]) -> Option<()>,
) -> Option<()> {
    let mut start = 0;
    for end in memchr_iter(b'\n', piece) {
        each(at + start, &piece[start..end])?;
        start = end + 1;
    }
    Some(())
}

/// The index. Empty when there is none yet.
pub struct FileIndex {
    lines: Lines,
    /// Left out when matching directories: `$HOME/`, which every path in a
    /// home index starts with and whose letters would match any query.
    prefix: Vec<u8>,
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
        let open = || {
            let file = File::open(path).ok()?;
            let len = file.metadata().ok()?.len() as usize;
            Some(Lines::File(file, len))
        };
        Self {
            lines: open().unwrap_or(Lines::Bytes(Vec::new())),
            prefix: home_prefix(),
        }
    }

    /// Leaves `prefix` out when matching directories, in place of `$HOME/`.
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.as_bytes().to_vec();
        self
    }

    /// An index of the lines in `bytes`: for tests, and for matching a handful
    /// of paths with the same rules.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            lines: Lines::Bytes(bytes.to_vec()),
            prefix: home_prefix(),
        }
    }

    /// The number of paths.
    pub fn len(&self) -> usize {
        let mut count = 0;
        self.lines.each(0, self.lines.len(), &|| false, |_, _| {
            count += 1;
            Some(())
        });
        count
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() == 0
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
        let lines = &self.lines;
        if query.trim().is_empty() || self.is_empty() || limit == 0 {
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
            .min(lines.len() / (256 << 10) + 1);
        let chunks = split(lines, threads);
        let name_hits = AtomicUsize::new(0);
        let heaps: Vec<Option<(Heap, Heap)>> = std::thread::scope(|scope| {
            let workers: Vec<_> = chunks
                .iter()
                .map(|&(start, end)| {
                    let (pattern, needles, name_hits) = (&pattern, &needles, &name_hits);
                    scope.spawn(move || {
                        let chunk = Chunk {
                            lines,
                            start,
                            end,
                            query,
                            pattern,
                            needles,
                            limit,
                            prefix: &self.prefix,
                        };
                        search_chunk(chunk, name_hits, cancelled)
                    })
                })
                .collect();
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
        for (tier, _, _, start, len, score) in all {
            if cancelled() {
                return None;
            }
            let Some(line) = lines.at(start, len as usize) else {
                continue;
            };
            let path = line.strip_suffix(b"/").unwrap_or(&line);
            let path = String::from_utf8_lossy(path).into_owned();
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
        if query.trim().is_empty() || self.is_empty() {
            return Some(0);
        }
        if cancelled() {
            return None;
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let needles = needles(query);
        let lines = &self.lines;
        let threads = COUNT_THREADS.min(lines.len() / (256 << 10) + 1);
        std::thread::scope(|scope| {
            let workers: Vec<_> = split(lines, threads)
                .into_iter()
                .map(|(start, end)| {
                    let (pattern, needles) = (&pattern, &needles);
                    let chunk = Chunk {
                        lines,
                        start,
                        end,
                        query,
                        pattern,
                        needles,
                        limit: 0,
                        prefix: &self.prefix,
                    };
                    scope.spawn(move || count_lines(chunk, found, cancelled))
                })
                .collect();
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
/// (`closeness`) and down for each folder level of `path` (`DEEPER`). The
/// index picks its candidates by it too, so that a close match is not
/// dropped for a long path before it is ranked.
fn weighted(score: u32, closeness: u8, path: &[u8]) -> f64 {
    let close = [1.0, 1.15, 1.3, 1.5][closeness.min(3) as usize];
    let depth = memchr_iter(b'/', path).count() as i32;
    score as f64 * close * DEEPER.powi(depth)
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
            let weight = weighted(c.hit.score, c.hit.closeness, c.hit.path.as_bytes());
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
/// the order of results. Last, the line's length and its match score.
type Entry = (u8, u32, Reverse<u32>, usize, u32, u32);
const NAME: u8 = 1;
const PATH: u8 = 0;
/// The best entries so far, the worst on top so it can be dropped.
type Heap = BinaryHeap<Reverse<Entry>>;

/// One thread's share of a search.
struct Chunk<'a> {
    lines: &'a Lines,
    start: usize,
    end: usize,
    query: &'a str,
    pattern: &'a Pattern,
    needles: &'a [Vec<u8>],
    limit: usize,
    prefix: &'a [u8],
}

/// `name_hits` counts name matches over all threads: once it reaches
/// `limit`, no thread needs to score directory-only matches, which could
/// not make the results. Returns the best entries and, apart from them,
/// the names that are a whole word of the query and match it only with
/// their directories.
fn search_chunk(
    chunk: Chunk,
    name_hits: &AtomicUsize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<(Heap, Heap)> {
    let Chunk {
        lines,
        start,
        end,
        query,
        pattern,
        needles,
        limit,
        prefix,
    } = chunk;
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
    let keep = |heap: &mut Heap, entry: Entry| {
        if heap.len() < limit {
            heap.push(Reverse(entry));
        } else if heap.peek().is_some_and(|Reverse(worst)| entry > *worst) {
            heap.pop();
            heap.push(Reverse(entry));
        }
    };
    lines.each(start, end, cancelled, |at, line| {
        let trimmed = line.strip_suffix(b"/").unwrap_or(line);
        let name = &trimmed[memrchr(b'/', trimmed).map_or(0, |i| i + 1)..];
        let len = line.len() as u32;
        // Non-ASCII text goes to the matcher regardless: it folds accents,
        // which the byte prefilter cannot.
        if (!name.is_ascii() || needles.iter().all(|n| has_subsequence(name, n)))
            && let Ok(text) = std::str::from_utf8(name)
            && let Some(score) = score(text)
        {
            name_hits.fetch_add(1, Ordering::Relaxed);
            let weight = weighted(score, closeness(text, query), trimmed);
            let weight = (weight * 1024.0) as u32;
            keep(&mut heap, (NAME, weight, Reverse(len), at, len, score));
            return Some(());
        }
        // In "projects rn", the parent can supply "projects" while "rn" is
        // the whole name. Such names count even when there are already
        // enough that match the full query. Until then every line gets
        // here, and the prefilter below drops most of them for less.
        let is_word = || words.len() > 1 && words.iter().any(|w| name.eq_ignore_ascii_case(w));
        if name_hits.load(Ordering::Relaxed) >= limit && !is_word() {
            return Some(());
        }
        let rest = line.strip_prefix(prefix).unwrap_or(line);
        if rest.is_ascii() && !needles.iter().all(|n| has_subsequence(rest, n)) {
            return Some(());
        }
        if let Ok(text) = std::str::from_utf8(rest)
            && let Some(score) = score(text)
        {
            let (heap, tier) = if is_word() {
                (&mut qualified, NAME)
            } else {
                (&mut heap, PATH)
            };
            let close = std::str::from_utf8(name).map_or(0, |name| closeness(name, query));
            let weight = (weighted(score, close, trimmed) * 1024.0) as u32;
            keep(heap, (tier, weight, Reverse(len), at, len, score));
        }
        Some(())
    })?;
    Some((heap, qualified))
}

/// How many lines match as in `search_chunk`: by name, or with their
/// directories. `found` grows by them along the way.
fn count_lines(
    chunk: Chunk,
    found: &AtomicUsize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<usize> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut indices = Vec::new();
    let mut matches = |text: &[u8]| {
        (!text.is_ascii() || chunk.needles.iter().all(|n| has_subsequence(text, n)))
            && std::str::from_utf8(text).is_ok_and(|text| {
                let text = crate::rank::matchable(text, &mut buf);
                crate::rank::tight_score(chunk.pattern, text, &mut matcher, &mut indices).is_some()
            })
    };
    let (mut count, mut told, mut seen) = (0, 0, 0usize);
    let Chunk { start, end, .. } = chunk;
    chunk.lines.each(start, end, cancelled, |_, line| {
        if seen.is_multiple_of(4096) {
            found.fetch_add(count - told, Ordering::Relaxed);
            told = count;
        }
        seen += 1;
        let trimmed = line.strip_suffix(b"/").unwrap_or(line);
        let name = &trimmed[memrchr(b'/', trimmed).map_or(0, |i| i + 1)..];
        if matches(name) || matches(line.strip_prefix(chunk.prefix).unwrap_or(line)) {
            count += 1;
        }
        Some(())
    })?;
    found.fetch_add(count - told, Ordering::Relaxed);
    Some(count)
}

/// `threads` byte ranges covering `lines`, each ending at a line end.
fn split(lines: &Lines, threads: usize) -> Vec<(usize, usize)> {
    let mut chunks = Vec::with_capacity(threads);
    let mut start = 0;
    for i in 1..=threads {
        let mut end = lines.len() * i / threads;
        if i < threads {
            end = lines.line_end(end.max(start));
        }
        if end > start {
            chunks.push((start, end));
        }
        start = end;
        if start >= lines.len() {
            break;
        }
    }
    chunks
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

/// Whether `needle` (lowercase) appears in `hay` in order, ignoring ASCII
/// case.
pub fn has_subsequence(hay: &[u8], needle: &[u8]) -> bool {
    let mut at = 0;
    for &c in needle {
        let rest = &hay[at..];
        let found = if c.is_ascii_lowercase() {
            memchr2(c, c.to_ascii_uppercase(), rest)
        } else {
            memchr(c, rest)
        };
        match found {
            Some(i) => at += i + 1,
            None => return false,
        }
    }
    true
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
        let copy = FileIndex::from_bytes(text.as_bytes());
        for index in [in_a_file("stale", text.as_bytes()), copy] {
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
    }

    #[test]
    fn chunks_cover_everything_on_line_ends() {
        let text = b"aa\nbbbb\nc\ndddddd\ne\n";
        for threads in 1..8 {
            let chunks = split(&Lines::Bytes(text.to_vec()), threads);
            assert_eq!(chunks.first().unwrap().0, 0);
            assert_eq!(chunks.last().unwrap().1, text.len());
            for pair in chunks.windows(2) {
                assert_eq!(pair[0].1, pair[1].0);
                assert_eq!(text[pair[0].1 - 1], b'\n');
            }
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

    /// An index of `text` in a file, which is read in pieces of a few bytes.
    fn in_a_file(name: &str, text: &[u8]) -> FileIndex {
        let file = std::env::temp_dir().join(format!("rn-{name}-{}.idx", std::process::id()));
        std::fs::write(&file, text).unwrap();
        let index = FileIndex::open(&file);
        // It stays open.
        std::fs::remove_file(file).unwrap();
        index
    }

    #[test]
    fn a_file_is_searched_as_its_text_is() {
        let long = format!("/home/u/{}/report", "deep/".repeat(3 * PIECE));
        let mut text = String::new();
        // Every length, so that every part of a line is cut somewhere.
        for i in 0..2 * PIECE {
            let pad = "x".repeat(i);
            text += &format!("/home/u/{pad}/Žurka {i}.md\n/home/u/reports/{pad}/\n\n");
        }
        text += &format!("{long}\n/home/u/projects/rn/\n/home/u/é/report.md\n/home/u/cut report");
        for text in [
            text.as_str(),
            &format!("{long}\n"),
            "/a/report\n",
            "report",
            "\n",
            "",
        ] {
            let (file, copy) = (
                in_a_file("pieces", text.as_bytes()),
                FileIndex::from_bytes(text.as_bytes()),
            );
            assert_eq!(file.len(), text.matches('\n').count());
            assert_eq!(file.is_empty(), text.is_empty());
            for query in [
                "report",
                "zurka 7",
                "reports xx",
                "projects rn",
                "md$",
                "zq",
            ] {
                let hits = file.search(query, 40, &never);
                assert_eq!(hits, copy.search(query, 40, &never), "{query:?}");
                let count = |index: &FileIndex| index.count(query, &AtomicUsize::new(0), &never);
                assert_eq!(count(&file), count(&copy), "{query:?}");
            }
        }
        assert!(FileIndex::open(Path::new("/nonexistent/files.idx")).is_empty());
    }

    #[test]
    fn threads_share_a_file_at_its_line_ends() {
        let text: Vec<u8> = (0..60)
            .flat_map(|i| [vec![b'a'; i * 5], vec![b'\n']].concat())
            .collect();
        let file = in_a_file("split", &text);
        for threads in 1..40 {
            let copy = Lines::Bytes(text.clone());
            assert_eq!(split(&file.lines, threads), split(&copy, threads));
        }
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
