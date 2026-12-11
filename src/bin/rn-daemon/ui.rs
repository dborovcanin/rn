//! The window: a search field and a list, on a layer surface above other
//! windows. Hidden between uses, not destroyed, so showing it is instant;
//! and showing it again on the same view and query rebuilds nothing.

use crate::daemon;
use crate::rows::{Action, Icon, Row, RowList};
use crate::search::{FileSearch, Found};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use rn::apps::{self, App};
use rn::clipboard;
use rn::frecency::Frecency;
use rn::rank::{self, Ranker, Weights};
use rn::views::{self, Kind, VIEWS};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const WIDTH: i32 = 960;
const HEIGHT: i32 = 600;
/// The list's share of the height, under the search field.
const BODY_HEIGHT: i32 = HEIGHT - 76;
const ICON_THEME: &str = "Papirus-Dark";
/// Apps listed for a query in the apps view.
const MAX_APPS: usize = 50;
/// In root: up to this many apps whose name matches first, then the files,
/// then the other apps.
const ROOT_APPS_FIRST: usize = 6;
const ROOT_FILES: usize = 10;
/// Root searches files from this many characters.
const ROOT_FILES_FROM: usize = 2;
const FILES_LIMIT: usize = 100;
/// The search keeps this many times the shown files by match, then ranks
/// them again by use and time.
const FILE_CANDIDATES: usize = 4;

/// Every node the window draws is styled here, since the user's own GTK
/// stylesheet (loaded just below this one) colours entries, lists, rows and
/// selections for ordinary apps.
const CSS: &str = r#"
window.rn { background: transparent; }
.frame {
  background: #1e1e2e; color: #cdd6f4;
  border: 3px solid #89b4fa; border-radius: 16px; padding: 10px;
  font-family: "JetBrainsMonoNL NF"; font-size: 12pt;
}
.bar entry, .bar entry > text {
  background: transparent; border: none; box-shadow: none; outline: none;
  color: inherit;
}
.bar entry { font-size: 15pt; min-height: 36px; padding: 4px 8px; }
.bar entry > text > placeholder { color: alpha(#cdd6f4, 0.5); }
.bar entry selection { background: alpha(#89b4fa, 0.4); color: inherit; }
.chip {
  background: #89b4fa; color: #1e1e2e; border-radius: 8px;
  padding: 2px 10px; font-weight: bold;
}
.body { margin-top: 8px; }
scrolledwindow { background: transparent; color: inherit; }
list.rows { background: transparent; color: inherit; }
list.rows > row {
  background: transparent; color: inherit;
  border-radius: 10px; padding: 6px 10px;
}
list.rows > row:hover { background: alpha(#89b4fa, 0.10); }
list.rows > row.selected { background: alpha(#89b4fa, 0.25); }
.subtitle { opacity: 0.6; font-size: 10pt; }
.accessory { opacity: 0.6; font-size: 10pt; margin-left: 8px; }
"#;

pub struct Launcher {
    window: gtk::Window,
    entry: gtk::Entry,
    chip: gtk::Label,
    body: gtk::Box,
    rows: Rc<RowList>,
    /// The view shown, an index into `VIEWS`.
    view: Cell<usize>,
    /// Set while the field's text is changed from here, not typed.
    quiet: Cell<bool>,
    /// Counts refreshes; results for an older one are dropped.
    generation: Cell<u64>,
    apps: Vec<App>,
    ranker: RefCell<Ranker>,
    frecency: RefCell<Frecency>,
    files: FileSearch,
    /// Root: the apps of the current query, which the files go between,
    /// after the first `root_split`.
    root_apps: RefCell<Vec<Row>>,
    root_split: Cell<usize>,
}

impl Launcher {
    pub fn new() -> Rc<Self> {
        let display = gdk::Display::default().expect("GTK is initialised");
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_icon_theme_name(Some(ICON_THEME));
        }
        let css = gtk::CssProvider::new();
        css.load_from_string(CSS);
        // Above the user's own ~/.config/gtk-4.0/gtk.css, which colours every
        // list and scrolled window and would square off the frame's insides.
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
        );

        let window = gtk::Window::new();
        window.add_css_class("rn");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_namespace(Some("rn"));
        window.set_anchor(Edge::Top, true);
        // As small as the content: the field alone, or the field and the
        // list. A resizable window keeps the size it was first shown at.
        window.set_default_size(WIDTH, 1);
        window.set_resizable(false);

        let chip = gtk::Label::new(None);
        chip.add_css_class("chip");
        chip.set_visible(false);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.set_placeholder_text(Some("Search"));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("bar");
        bar.append(&chip);
        bar.append(&entry);

        let rows = RowList::new();
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.add_css_class("body");
        body.set_size_request(-1, BODY_HEIGHT);
        body.append(&rows.scroller);
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("frame");
        // Children are clipped to the rounded corners.
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.append(&bar);
        frame.append(&body);
        window.set_child(Some(&frame));

        let (files, found) = FileSearch::new(rn::index::path());
        let launcher = Rc::new(Self {
            window,
            entry,
            chip,
            body,
            rows,
            view: Cell::new(0),
            quiet: Cell::new(false),
            generation: Cell::new(0),
            apps: apps::load(),
            ranker: RefCell::default(),
            frecency: RefCell::new(Frecency::open(&rn::dirs::data())),
            files,
            root_apps: RefCell::default(),
            root_split: Cell::new(0),
        });
        launcher.connect();
        let this = launcher.clone();
        glib::spawn_future_local(async move {
            while let Ok(found) = found.recv().await {
                this.files_found(found);
            }
        });
        launcher.refresh();
        launcher
    }

    fn connect(self: &Rc<Self>) {
        let this = self.clone();
        self.entry.connect_changed(move |_| this.changed());
        let this = self.clone();
        self.rows.connect_activate(move |i| this.activate(i, false));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let this = self.clone();
        keys.connect_key_pressed(move |_, key, _, state| this.key(key, state));
        self.window.add_controller(keys);
        // Centres the full window on the output the surface lands on, from
        // the top edge, so the list grows down from a field that stays put.
        WidgetExt::realize(&self.window);
        if let Some(surface) = self.window.surface() {
            let window = self.window.clone();
            surface.connect_enter_monitor(move |_, monitor| {
                let height = monitor.geometry().height();
                window.set_margin(Edge::Top, ((height - HEIGHT) / 2).max(0));
            });
        }
    }

    /// Called when the index was rebuilt.
    pub fn index_changed(&self) {
        self.files.reload_if_changed();
    }

    /// Shows `view`, or hides the window when it shows that view already.
    pub fn toggle(self: &Rc<Self>, view: usize) {
        if self.window.is_visible() && self.view.get() == view {
            self.hide();
        } else {
            self.open(view, "");
        }
    }

    /// Shows `view` with `query` typed.
    pub fn open(self: &Rc<Self>, view: usize, query: &str) {
        let shown = self.window.is_visible();
        if !shown {
            self.files.reload_if_changed();
        }
        if view != self.view.get() || self.entry.text() != query {
            self.set_view(view);
            self.set_query(query);
            self.refresh();
        }
        if !shown {
            self.window.set_visible(true);
            self.window.present();
        }
        self.entry.grab_focus();
        self.entry.set_position(-1);
    }

    /// Hides the window. What it showed stays, so showing the same again
    /// costs nothing.
    fn hide(self: &Rc<Self>) {
        self.window.set_visible(false);
        self.files.cancel(self.next_generation());
        // glibc keeps what was freed unless asked to hand it back.
        glib::timeout_add_local_once(Duration::from_millis(300), || unsafe {
            libc::malloc_trim(0);
        });
    }

    fn set_view(&self, view: usize) {
        self.view.set(view);
        self.chip.set_text(VIEWS[view].title);
        self.chip.set_visible(view != 0);
    }

    /// Puts `query` in the field without treating it as typing.
    fn set_query(&self, query: &str) {
        if self.entry.text() != query {
            self.quiet.set(true);
            self.entry.set_text(query);
            self.quiet.set(false);
        }
    }

    fn next_generation(&self) -> u64 {
        self.generation.set(self.generation.get() + 1);
        self.generation.get()
    }

    fn changed(self: &Rc<Self>) {
        if self.quiet.get() {
            return;
        }
        let text = self.entry.text();
        if self.view.get() == 0
            && let Some((view, rest)) = views::split_prefix(&text)
        {
            // Not from inside the field's own signal.
            let (this, rest) = (self.clone(), rest.to_string());
            glib::idle_add_local_once(move || {
                this.set_view(view);
                this.set_query(&rest);
                this.entry.set_position(-1);
                this.refresh();
            });
            return;
        }
        self.refresh();
    }

    /// Lists what the view finds for the query. Apps are ranked at once;
    /// files arrive from the search thread (`files_found`).
    fn refresh(&self) {
        let generation = self.next_generation();
        let text = self.entry.text().to_string();
        let view = &VIEWS[self.view.get()];
        // Compact: the field alone until something is typed. A shown window
        // does not resize to new content by itself; asking the surface for a
        // new layout does, in place, where hiding and showing it again blinks.
        let full = !text.is_empty() || view.lists_when_empty;
        if self.body.get_visible() != full {
            self.body.set_visible(full);
            if let Some(surface) = self.window.surface() {
                surface.request_layout();
            }
        }
        match view.kind {
            Kind::Root if text == ":" => {
                self.files.cancel(generation);
                self.rows.set(view_rows(), false);
            }
            Kind::Root => {
                let (apps, by_name) = self.root_app_rows(&text);
                self.rows.set(apps.clone(), false);
                *self.root_apps.borrow_mut() = apps;
                self.root_split.set(by_name.min(ROOT_APPS_FIRST));
                if text.trim().chars().count() >= ROOT_FILES_FROM {
                    self.files
                        .request(generation, text, ROOT_FILES * FILE_CANDIDATES);
                } else {
                    self.files.cancel(generation);
                }
            }
            Kind::Apps => {
                self.files.cancel(generation);
                self.rows.set(self.app_rows(&text, MAX_APPS), false);
            }
            Kind::Files if text.trim().is_empty() => {
                self.files.cancel(generation);
                self.rows.set(Vec::new(), false);
            }
            // The rows of the last query stay until this one's arrive.
            Kind::Files => self
                .files
                .request(generation, text, FILES_LIMIT * FILE_CANDIDATES),
        }
    }

    /// Apps by match and use; by use, then name, when nothing is typed.
    fn app_rows(&self, query: &str, limit: usize) -> Vec<Row> {
        let found = self.rank_apps(query, limit);
        self.rows_for_apps(found)
    }

    /// Root's apps: those whose name matches first, then those matched
    /// only by their description or keywords; and how many are the first.
    fn root_app_rows(&self, query: &str) -> (Vec<Row>, usize) {
        if query.is_empty() {
            return (Vec::new(), 0);
        }
        let found = self.rank_apps(query, MAX_APPS);
        let names = self
            .ranker
            .borrow_mut()
            .name_matches(&self.apps, query, &found);
        let (mut first, rest): (Vec<_>, Vec<_>) = found
            .into_iter()
            .zip(names)
            .partition(|(_, by_name)| *by_name);
        let count = first.len();
        first.extend(rest);
        (
            self.rows_for_apps(first.into_iter().map(|(i, _)| i).collect()),
            count,
        )
    }

    fn rank_apps(&self, query: &str, limit: usize) -> Vec<usize> {
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        self.ranker
            .borrow_mut()
            .rank_by(&self.apps, query, limit, |i| {
                rank::boost(&frecency.signals(&self.apps[i].key()), Weights::APPS, now)
            })
    }

    fn rows_for_apps(&self, found: Vec<usize>) -> Vec<Row> {
        found
            .into_iter()
            .map(|i| {
                let app = &self.apps[i];
                Row {
                    title: app.name.clone(),
                    subtitle: app.subtitle.clone(),
                    icon: if app.icon.starts_with('/') {
                        Icon::Path(app.icon.clone())
                    } else {
                        Icon::Name(app.icon.clone())
                    },
                    accessory: String::new(),
                    action: Action::Launch(i),
                }
            })
            .collect()
    }

    /// Search results, ranked again with use and time, and files picked
    /// before that match.
    fn files_found(&self, found: Found) {
        if found.generation != self.generation.get() {
            return;
        }
        let kind = VIEWS[self.view.get()].kind;
        let limit = if kind == Kind::Root {
            ROOT_FILES
        } else {
            FILES_LIMIT
        };
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        let picked = rn::files::match_paths(
            &found.query,
            frecency.keys_with("file:").map(|(key, _)| &key[5..]),
        );
        let mut candidates = found.candidates;
        candidates.extend(rn::files::with_times(picked));
        let ranked = rn::files::rank(
            candidates,
            |path| frecency.signals(&format!("file:{path}")),
            now,
            limit,
        );
        drop(frecency);
        let files: Vec<Row> = ranked
            .into_iter()
            .map(|c| {
                let path = c.hit.path;
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
                Row {
                    title: name.to_string(),
                    subtitle: rn::dirs::tilde(if dir.is_empty() { "/" } else { dir }),
                    icon: Icon::File {
                        path: path.clone(),
                        is_dir: c.hit.is_dir,
                    },
                    accessory: match kind {
                        Kind::Root if c.hit.is_dir => "Folder".into(),
                        Kind::Root => "File".into(),
                        _ => c
                            .modified
                            .map(|t| clipboard::age_short(now - t))
                            .unwrap_or_default(),
                    },
                    action: Action::OpenPath(path),
                }
            })
            .collect();
        if kind == Kind::Root {
            let apps = self.root_apps.borrow();
            let split = self.root_split.get().min(apps.len());
            let mut rows = apps[..split].to_vec();
            rows.extend(files);
            rows.extend_from_slice(&apps[split..]);
            self.rows.set(rows, true);
        } else {
            self.rows.set(files, false);
        }
    }

    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if key == gdk::Key::Escape {
            self.hide();
        } else if key == gdk::Key::Down || ctrl && (key == gdk::Key::j || key == gdk::Key::n) {
            self.rows.step(1);
        } else if key == gdk::Key::Up || ctrl && (key == gdk::Key::k || key == gdk::Key::p) {
            self.rows.step(-1);
        } else if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
            if let Some(i) = self.rows.selected() {
                self.activate(i, ctrl);
            }
        } else if ctrl && shift && (key == gdk::Key::C || key == gdk::Key::c) {
            self.copy_path();
        } else if key == gdk::Key::BackSpace && self.entry.text().is_empty() && self.view.get() != 0
        {
            self.set_view(0);
            self.refresh();
        } else {
            return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
    }

    /// Return, or Ctrl+Return (`second`): files open their folder instead.
    fn activate(self: &Rc<Self>, i: usize, second: bool) {
        let Some(action) = self.rows.action(i) else {
            return;
        };
        let now = clipboard::now();
        match action {
            Action::Launch(i) => {
                let app = &self.apps[i];
                if let Err(error) = app.launch(if daemon::renderer_was_chosen() {
                    // The renderer chosen for this window is not the app's.
                    &["GSK_RENDERER"]
                } else {
                    &[]
                }) {
                    eprintln!("rn: cannot start {}: {error}", app.name);
                }
                self.frecency.borrow_mut().record(&app.key(), now);
                self.hide();
            }
            Action::OpenView(view) => {
                self.set_view(view);
                self.set_query("");
                self.refresh();
            }
            Action::OpenPath(path) => {
                let target = if second {
                    path.rsplit_once('/')
                        .map_or("/", |(dir, _)| if dir.is_empty() { "/" } else { dir })
                } else {
                    &path
                };
                if let Err(error) = apps::spawn_detached(&["xdg-open".into(), target.into()], &[]) {
                    eprintln!("rn: cannot open {target}: {error}");
                }
                self.frecency
                    .borrow_mut()
                    .record(&format!("file:{path}"), now);
                self.hide();
            }
        }
    }

    /// Ctrl+Shift+C on a file: copies its path.
    fn copy_path(self: &Rc<Self>) {
        if let Some(Action::OpenPath(path)) = self.rows.selected().and_then(|i| self.rows.action(i))
        {
            if let Err(error) = clipboard::copy("text/plain;charset=utf-8", path.as_bytes()) {
                eprintln!("rn: {error}");
            }
            self.hide();
        }
    }

    /// The rows shown, for `rn rows`; the selected row's accessory starts
    /// with `*`. Empty while the window is hidden.
    pub fn rows(&self) -> Vec<[String; 3]> {
        if !self.window.is_visible() {
            return Vec::new();
        }
        let mut rows = self.rows.texts();
        if let Some(row) = self.rows.selected().and_then(|i| rows.get_mut(i)) {
            row[2].insert(0, '*');
        }
        rows
    }

    /// The window's size now, for `rn mem`.
    pub fn size(&self) -> String {
        let surface = self
            .window
            .surface()
            .map(|s| format!("{}x{}", s.width(), s.height()))
            .unwrap_or_default();
        format!(
            "window {}x{}, surface {surface}, list shown {}, rows {}",
            self.window.width(),
            self.window.height(),
            self.body.get_visible(),
            self.rows.len()
        )
    }
}

/// Every view with a prefix, for `:`.
fn view_rows() -> Vec<Row> {
    VIEWS
        .iter()
        .enumerate()
        .filter_map(|(i, view)| {
            Some(Row {
                title: view.title.into(),
                subtitle: format!("{}:   rn toggle {}", view.prefix?, view.name),
                icon: Icon::Name("view-list-symbolic".into()),
                accessory: String::new(),
                action: Action::OpenView(i),
            })
        })
        .collect()
}
