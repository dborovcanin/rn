//! One watch per application directory. Package managers often replace
//! many desktop entries together, so wait for the burst to finish.
use crate::ui::Launcher;
use gtk4::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Weak;
use std::time::Duration;

#[derive(Default)]
pub struct AppWatch {
    monitors: RefCell<HashMap<(PathBuf, PathBuf), gio::FileMonitor>>,
    timer: RefCell<Option<glib::SourceId>>,
    scanning: Cell<bool>,
    again: Cell<bool>,
}

impl AppWatch {
    pub fn update(&self, dirs: Vec<PathBuf>, launcher: &Weak<Launcher>) {
        let mut old = self.monitors.take();
        // The first watches follow the daemon's own scan by moments: no
        // second scan for them.
        let first = old.is_empty();
        let mut next = HashMap::new();
        let mut added = false;
        for dir in dirs {
            // When applications/ doesn't exist yet, follow its nearest
            // existing ancestor, ignoring changes to unrelated siblings.
            let Some(parent) = dir.ancestors().find(|p| p.is_dir()) else {
                continue;
            };
            let key = (parent.to_owned(), dir);
            if next.contains_key(&key) {
                continue;
            }
            if let Some(monitor) = old.remove(&key).filter(|m| !m.is_cancelled()) {
                next.insert(key, monitor);
                continue;
            }
            let file = gio::File::for_path(&key.0);
            let monitor =
                match file.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
                    Ok(monitor) => monitor,
                    Err(e) => {
                        eprintln!("rn: cannot monitor {}: {e}", key.0.display());
                        continue;
                    }
                };
            let me = launcher.clone();
            let target = key.1.clone();
            monitor.connect_changed(move |monitor, changed, _, event| {
                let Some(path) = changed.path() else { return };
                if !target.starts_with(&path) && !path.starts_with(&target) {
                    return;
                }
                if changed == &file && event == gio::FileMonitorEvent::Deleted {
                    monitor.cancel();
                }
                if let Some(this) = me.upgrade() {
                    this.app_watch.schedule(&me);
                }
            });
            next.insert(key, monitor);
            added = true;
        }
        self.monitors.replace(next);
        // Close the gap between reading a new directory and watching it.
        if added && !first {
            self.schedule(launcher);
        }
    }

    fn schedule(&self, launcher: &Weak<Launcher>) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        let me = launcher.clone();
        let timer = glib::timeout_add_local_once(Duration::from_millis(500), move || {
            if let Some(this) = me.upgrade() {
                this.app_watch.timer.take();
                this.rescan_apps();
            }
        });
        self.timer.replace(Some(timer));
    }

    pub fn begin(&self) -> bool {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if self.scanning.replace(true) {
            self.again.set(true);
            return false;
        }
        true
    }

    pub fn finish(&self) -> bool {
        self.scanning.set(false);
        self.again.take()
    }
}
