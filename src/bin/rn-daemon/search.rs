//! File search off the main thread. A query waits `DEBOUNCE` for the next
//! key before it runs, so typing a word costs one search rather than one
//! per letter; a newer query cancels an older one waiting or running.
//! Results come back to the main loop over a channel.

use gtk4::glib;
use rn::clipboard;
use rn::files::{self, CANDIDATES_PER_RESULT, Candidate, FileIndex};
use rn::frecency::Frecency;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// How long a file query waits for the next key.
pub const DEBOUNCE: Duration = Duration::from_millis(50);

pub struct Found {
    pub generation: u64,
    pub query: String,
    /// Best first, with the files picked before that match.
    pub ranked: Vec<Candidate>,
    /// There are more than those.
    pub more: bool,
    /// The files known to match, and whether they are all: the index stops
    /// at a multiple of what is shown.
    pub known: usize,
    pub all: bool,
}

/// Searches run at once. One held up by a network mount does not stop the
/// next, but typing on meanwhile does not leave a thread behind a key.
const SEARCHES: usize = 4;

type Job = Box<dyn FnOnce() + Send>;

/// Runs searches on threads that end with the last of them. While all are
/// busy only the newest search waits; the ones before it are cancelled.
#[derive(Default)]
struct Pool {
    busy: usize,
    next: Option<Job>,
}

impl Pool {
    fn run(pool: &Arc<Mutex<Self>>, job: Job) {
        let mut state = pool.lock().unwrap();
        if state.busy == SEARCHES {
            state.next = Some(job);
            return;
        }
        state.busy += 1;
        drop(state);
        let pool = pool.clone();
        std::thread::spawn(move || {
            let mut job = job;
            loop {
                // One that panics must not take its place with it.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                let mut state = pool.lock().unwrap();
                match state.next.take() {
                    Some(next) => job = next,
                    None => {
                        state.busy -= 1;
                        return;
                    }
                }
            }
        });
    }
}

pub struct FileSearch {
    path: PathBuf,
    index: RefCell<Arc<FileIndex>>,
    stamp: Cell<Option<SystemTime>>,
    /// The newest query's generation: a search for an older one stops.
    current: Arc<AtomicU64>,
    waiting: Rc<RefCell<Option<glib::SourceId>>>,
    pool: Arc<Mutex<Pool>>,
    found: async_channel::Sender<Found>,
}

impl FileSearch {
    pub fn new(path: PathBuf) -> (Self, async_channel::Receiver<Found>) {
        let (found, receiver) = async_channel::unbounded();
        let search = Self {
            index: RefCell::new(Arc::new(FileIndex::open(&path))),
            stamp: Cell::new(modified(&path)),
            path,
            current: Arc::default(),
            waiting: Rc::default(),
            pool: Arc::default(),
            found,
        };
        (search, receiver)
    }

    /// Maps the index again when the file was replaced since; whether it was.
    pub fn reload_if_changed(&self) -> bool {
        let stamp = modified(&self.path);
        let changed = stamp != self.stamp.get();
        if changed {
            self.stamp.set(stamp);
            *self.index.borrow_mut() = Arc::new(FileIndex::open(&self.path));
        }
        changed
    }

    /// Searches for `query` after the debounce and ranks what it finds with
    /// the use in `history`, keeping the best `limit`; anything older is
    /// cancelled. Ranking looks at each file, which a network mount can hold
    /// up, so it is done here too.
    pub fn request(&self, generation: u64, query: String, limit: usize, history: Frecency) {
        self.cancel(generation);
        let index = self.index.borrow().clone();
        let (current, found, waiting) = (
            self.current.clone(),
            self.found.clone(),
            self.waiting.clone(),
        );
        let pool = self.pool.clone();
        let source = glib::timeout_add_local_once(DEBOUNCE, move || {
            waiting.borrow_mut().take();
            let search = move || {
                let stale = || current.load(Ordering::Relaxed) != generation;
                let candidates = limit * CANDIDATES_PER_RESULT;
                let Some(hits) = index.search(&query, candidates, &stale) else {
                    return;
                };
                let all = hits.len() < candidates;
                let Some(candidates) = files::with_times(hits, &stale) else {
                    return;
                };
                let now = clipboard::now();
                let Some((ranked, known)) =
                    files::rank_with_history(candidates, &query, &history, now, limit, &stale)
                else {
                    return;
                };
                if !stale() {
                    let _ = found.send_blocking(Found {
                        generation,
                        query,
                        ranked,
                        more: known > limit,
                        known,
                        all,
                    });
                }
            };
            Pool::run(&pool, Box::new(search));
        });
        *self.waiting.borrow_mut() = Some(source);
    }

    /// Counts every match of `query` at idle priority, unless a newer query
    /// than `generation` comes first: nothing is sent then. Also returns how
    /// many it has found so far.
    pub fn count(
        &self,
        generation: u64,
        query: String,
    ) -> (async_channel::Receiver<usize>, Arc<AtomicUsize>) {
        let (done, counted) = async_channel::bounded(1);
        let progress = Arc::new(AtomicUsize::new(0));
        let found = progress.clone();
        let (index, current) = (self.index.borrow().clone(), self.current.clone());
        std::thread::spawn(move || {
            // SAFETY: on Linux this changes the calling thread alone, and
            // the threads it starts inherit it.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) };
            let stale = || current.load(Ordering::Relaxed) != generation;
            if let Some(count) = index.count(&query, &found, &stale) {
                let _ = done.send_blocking(count);
            }
        });
        (counted, progress)
    }

    /// Lets go of the index pages the searches mapped in, for a hidden
    /// window: clean page cache, but counted as this process's memory while
    /// mapped (74 MB for a home of 760k paths).
    pub fn release(&self) {
        self.index.borrow().release();
    }

    /// Drops any query waiting or running; `generation` is the newest.
    pub fn cancel(&self, generation: u64) {
        self.current.store(generation, Ordering::Relaxed);
        if let Some(source) = self.waiting.borrow_mut().take() {
            source.remove();
        }
    }
}

fn modified(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn busy_searches_are_bounded_and_the_newest_waits() {
        let pool = Arc::default();
        let (started, starts) = mpsc::channel();
        let held: Vec<_> = (0..SEARCHES + 3)
            .map(|i| {
                let (release, wait) = mpsc::channel::<()>();
                let started = started.clone();
                let job = move || {
                    started.send(i).unwrap();
                    if wait.recv().is_err() {
                        std::panic::resume_unwind(Box::new("not released"));
                    }
                };
                Pool::run(&pool, Box::new(job));
                release
            })
            .collect();
        let start = || starts.recv_timeout(Duration::from_secs(5));
        let mut first: Vec<_> = (0..SEARCHES).map(|_| start().unwrap()).collect();
        first.sort_unstable();
        assert_eq!(first, (0..SEARCHES).collect::<Vec<_>>());
        assert!(starts.try_recv().is_err(), "every place is taken");
        held[0].send(()).unwrap();
        assert_eq!(start(), Ok(SEARCHES + 2), "those before it are dropped");
        drop(held);
        // The places are free again, also after a panic.
        for _ in 0..500 {
            if pool.lock().unwrap().busy == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("searches never ended");
    }
}
