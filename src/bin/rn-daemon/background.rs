//! What the daemon runs beside the window: `rn index` at idle priority when
//! the index is stale and every `rescan_minutes`.

use gtk4::glib;
use rn::config::Config;
use std::cell::Cell;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

pub struct Background {
    rn: PathBuf,
    indexing: Cell<bool>,
}

impl Background {
    /// Starts the indexer if the index is stale, and its timer; `indexed`
    /// runs when an index run ends.
    pub fn start(config: &Config, indexed: impl Fn() + 'static) -> Rc<Self> {
        let rn = std::env::current_exe()
            .map(|e| e.with_file_name("rn"))
            .unwrap_or_else(|_| "rn".into());
        let this = Rc::new(Self {
            rn,
            indexing: Cell::new(false),
        });
        let indexed: Rc<dyn Fn()> = Rc::new(indexed);
        let every = Duration::from_secs(config.files.rescan_minutes.max(1) * 60);
        let age = std::fs::metadata(rn::index::path())
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok());
        if age.is_none_or(|age| age >= every) {
            this.index(indexed.clone());
        }
        let (weak, on_done) = (Rc::downgrade(&this), indexed.clone());
        glib::timeout_add_local(every, move || match weak.upgrade() {
            Some(this) => {
                this.index(on_done.clone());
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        this
    }

    /// Runs `rn index` unless a run is going on.
    pub fn index(self: &Rc<Self>, done: Rc<dyn Fn()>) {
        if self.indexing.get() {
            return;
        }
        let child = Command::new(&self.rn)
            .arg("index")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(child) = child else {
            eprintln!("rn: cannot run {} index", self.rn.display());
            return;
        };
        self.indexing.set(true);
        let weak = Rc::downgrade(self);
        glib::child_watch_add_local(glib::Pid(child.id() as i32), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.indexing.set(false);
                done();
            }
        });
    }
}
