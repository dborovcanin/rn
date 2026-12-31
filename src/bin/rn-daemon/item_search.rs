//! Searches the planner off the main thread, so that keys and the loading bar
//! go on meanwhile. As for files, a query waits `DEBOUNCE` for the next key,
//! and only the newest one is run.

use gtk4::glib;
use rn::planner::{Item, Place, Texts, agenda, search};
use rn::rank::Ranker;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};

use crate::search::DEBOUNCE;

pub struct ItemQuery {
    pub generation: u64,
    pub text: String,
    pub now: i64,
    /// Only what is still to do, as `agenda` lists it.
    pub open: bool,
    /// For the rows shown, listed again: it does not wait for a key.
    pub keep: bool,
    /// The item to select then.
    pub id: Option<i64>,
}

pub struct ItemsFound {
    pub query: ItemQuery,
    /// With how many of them, the first, are overdue; or why it failed.
    pub places: Result<(Vec<Place>, usize), String>,
}

type Job = (ItemQuery, Arc<Vec<Item>>);

pub struct ItemSearch {
    waiting: Rc<RefCell<Option<glib::SourceId>>>,
    /// Without a job the worker lets go of the store.
    jobs: mpsc::Sender<Option<Job>>,
}

impl ItemSearch {
    pub fn new() -> (Self, async_channel::Receiver<ItemsFound>) {
        let (jobs, queue) = mpsc::channel();
        let (found, receiver) = async_channel::unbounded();
        std::thread::spawn(move || run(&queue, &found));
        let waiting = Rc::default();
        (Self { waiting, jobs }, receiver)
    }

    pub fn request(&self, query: ItemQuery, items: Arc<Vec<Item>>) {
        self.stop_waiting();
        let keep = query.keep;
        let (jobs, job) = (self.jobs.clone(), Some((query, items)));
        if keep {
            let _ = jobs.send(job);
            return;
        }
        let waiting = self.waiting.clone();
        let source = glib::timeout_add_local_once(DEBOUNCE, move || {
            waiting.borrow_mut().take();
            let _ = jobs.send(job);
        });
        self.waiting.replace(Some(source));
    }

    /// For a hidden window.
    pub fn release(&self) {
        self.stop_waiting();
        let _ = self.jobs.send(None);
    }

    fn stop_waiting(&self) {
        if let Some(source) = self.waiting.take() {
            source.remove();
        }
    }
}

fn run(queue: &mpsc::Receiver<Option<Job>>, found: &async_channel::Sender<ItemsFound>) {
    let (mut store, mut ranker) = (None, Ranker::default());
    while let Ok(next) = queue.recv() {
        let Some((query, items)) = queue.try_iter().last().unwrap_or(next) else {
            store = None;
            continue;
        };
        if store.is_none() {
            store = Some(Texts::open(&rn::dirs::data()));
        }
        let list = if query.open { agenda } else { search };
        let places = match store.as_ref().expect("opened above") {
            Ok(texts) => list(&items, texts, &query.text, query.now, &mut ranker).map(|listed| {
                let overdue = listed.iter().filter(|l| l.overdue).count();
                (listed.iter().map(|l| l.place()).collect(), overdue)
            }),
            Err(error) => Err(error.clone()),
        };
        if places.is_err() {
            // Opened again for the next one.
            store = None;
        }
        let _ = found.send_blocking(ItemsFound { query, places });
    }
}
