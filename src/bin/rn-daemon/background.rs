//! What the daemon runs beside the window: `rn index` at idle priority when
//! the index is stale and every `rescan_minutes`, and the clipboard watcher
//! `wl-paste --watch rn clip-store`, which dies with the daemon. Pausing the
//! history ends the watcher; the pause is kept in `$XDG_STATE_HOME/rn`, so
//! it outlasts the daemon.

use gtk4::glib;
use rn::clipboard::Recording;
use rn::config::Config;
use rn::ipc::ClipOp;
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
    /// The clipboard history, as in the config.
    clip_enabled: bool,
    clip_paused: Cell<bool>,
}

/// Whether copies are recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipState {
    Recording,
    Paused,
    /// Off in the config; cannot be resumed from here.
    Off,
}

impl ClipState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Paused => "paused",
            Self::Off => "off",
        }
    }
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
            clip_enabled: config.clipboard.enabled,
            clip_paused: Cell::new(Recording::paused()),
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
        if this.clip_state() == ClipState::Recording {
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
        if let Err(error) = Recording::configure(&mut command) {
            eprintln!("rn: cannot read clipboard session: {error}");
            self.watch_later();
            return;
        }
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
        let id = child.id();
        *self.watcher.borrow_mut() = Some(child);
        let weak = Rc::downgrade(self);
        glib::child_watch_add_local(glib::Pid(id as i32), move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            // A watcher ended by a pause can be reaped after the next one
            // started; that one stays.
            let mut watcher = this.watcher.borrow_mut();
            if watcher.as_ref().is_none_or(|c| c.id() != id) {
                return;
            }
            watcher.take();
            drop(watcher);
            if this.stopping.get() || this.clip_paused.get() {
                return;
            }
            this.watch_later();
        });
    }

    /// Starts the watcher again after a delay, so one that cannot run does
    /// not spin.
    fn watch_later(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(10), move || {
            if let Some(this) = weak.upgrade()
                && !this.stopping.get()
                && this.clip_state() == ClipState::Recording
                && this.watcher.borrow().is_none()
            {
                this.watch();
            }
        });
    }

    pub fn clip_state(&self) -> ClipState {
        match (self.clip_enabled, self.clip_paused.get()) {
            (false, _) => ClipState::Off,
            (true, true) => ClipState::Paused,
            (true, false) => ClipState::Recording,
        }
    }

    /// `rn clip …` and Ctrl+Shift+P: pauses or resumes the history and
    /// remembers it. Resuming does not record what was copied meanwhile.
    pub fn clip(self: &Rc<Self>, op: ClipOp) -> Result<ClipState, String> {
        let state = self.clip_state();
        let pause = match (op, state) {
            (ClipOp::Status, _) => return Ok(state),
            (_, ClipState::Off) => {
                return Err("the clipboard history is off in config.toml".into());
            }
            (ClipOp::Pause, _) => true,
            (ClipOp::Resume, _) => false,
            (ClipOp::Toggle, _) => state == ClipState::Recording,
        };
        if pause == self.clip_paused.get() {
            return Ok(state);
        }
        if pause {
            // Stop recording before saving the pause, which can wait on a
            // copy being stored or fail; the pause holds either way.
            self.clip_paused.set(true);
            if let Some(mut child) = self.watcher.borrow_mut().take() {
                // Reaped by its child watch.
                let _ = child.kill();
            }
            Recording::set_paused(true).map_err(|error| {
                format!("paused, but the pause will not outlast the daemon: {error}")
            })?;
        } else {
            Recording::set_paused(false)
                .map_err(|error| format!("cannot resume clipboard recording: {error}"))?;
            self.clip_paused.set(false);
            if self.watcher.borrow().is_none() {
                self.watch();
            }
        }
        Ok(self.clip_state())
    }

    /// Ends the watcher, for a clean exit.
    pub fn stop(&self) {
        self.stopping.set(true);
        if let Some(child) = self.watcher.borrow_mut().as_mut() {
            let _ = child.kill();
        }
    }
}
