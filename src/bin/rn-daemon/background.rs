//! What the daemon runs beside the window: `rn index` at idle priority when
//! the index is stale and every `rescan_minutes`, and the clipboard watcher
//! `wl-paste --watch rn clip-store`, which dies with the daemon.

use gtk4::glib;
use rn::config::Config;
use std::cell::{Cell, RefCell};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

pub struct Background {
    rn: PathBuf,
    indexing: Cell<bool>,
    watcher: RefCell<Option<Child>>,
    stopping: Cell<bool>,
}

impl Background {
    /// Starts the indexer if the index is stale, its timer, and the
    /// clipboard watcher; `indexed` runs when an index run ends.
    pub fn start(config: &Config, indexed: impl Fn() + 'static) -> Rc<Self> {
        let rn = std::env::current_exe()
            .map(|e| e.with_file_name("rn"))
            .unwrap_or_else(|_| "rn".into());
        let this = Rc::new(Self {
            rn,
            indexing: Cell::new(false),
            watcher: RefCell::new(None),
            stopping: Cell::new(false),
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
        if config.clipboard.enabled {
            this.watch();
        }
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

    fn watch(self: &Rc<Self>) {
        let mut command = Command::new("wl-paste");
        command
            .arg("--watch")
            .arg(&self.rn)
            .arg("clip-store")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: prctl is async-signal-safe. The watcher gets SIGTERM when
        // the daemon dies, however it dies.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                eprintln!("rn: no clipboard history: cannot run wl-paste: {error}");
                return;
            }
        };
        let pid = glib::Pid(child.id() as i32);
        *self.watcher.borrow_mut() = Some(child);
        let weak = Rc::downgrade(self);
        glib::child_watch_add_local(pid, move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            this.watcher.borrow_mut().take();
            if this.stopping.get() {
                return;
            }
            // Started again after a pause, so a watcher that cannot run
            // does not spin.
            let weak = Rc::downgrade(&this);
            glib::timeout_add_local_once(Duration::from_secs(10), move || {
                if let Some(this) = weak.upgrade()
                    && !this.stopping.get()
                {
                    this.watch();
                }
            });
        });
    }

    /// Ends the watcher, for a clean exit.
    pub fn stop(&self) {
        self.stopping.set(true);
        if let Some(child) = self.watcher.borrow_mut().as_mut() {
            let _ = child.kill();
        }
    }
}
