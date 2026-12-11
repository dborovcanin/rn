//! The window: a search field and a list, on a layer surface above other
//! windows. Hidden between uses, not destroyed, so showing it is instant.

use crate::daemon;
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib, pango};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rn::apps::{self, App};
use rn::views::{self, VIEWS};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const WIDTH: i32 = 960;
const HEIGHT: i32 = 600;
/// The list's share of the height, under the search field.
const LIST_HEIGHT: i32 = HEIGHT - 76;
const ICON_SIZE: i32 = 32;
const ICON_THEME: &str = "Papirus-Dark";
/// Rows shown for a query; an empty query in a view that lists lists all.
const MAX_ROWS: usize = 50;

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
scrolledwindow { margin-top: 8px; background: transparent; color: inherit; }
listview { background: transparent; color: inherit; }
listview > row {
  background: transparent; color: inherit;
  border-radius: 10px; padding: 6px 10px;
}
listview > row:hover { background: alpha(#89b4fa, 0.10); }
listview > row:selected { background: alpha(#89b4fa, 0.25); color: inherit; }
.subtitle { opacity: 0.6; font-size: 10pt; }
"#;

/// One row of the list.
struct Row {
    title: String,
    subtitle: String,
    /// An icon name, or an absolute path.
    icon: String,
    action: Action,
}

#[derive(Clone, Copy)]
enum Action {
    /// Starts `apps[i]`.
    Launch(usize),
    /// Switches to `VIEWS[i]`.
    OpenView(usize),
}

pub struct Launcher {
    window: gtk::Window,
    entry: gtk::Entry,
    chip: gtk::Label,
    scroller: gtk::ScrolledWindow,
    list: gtk::ListView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    /// The view shown, an index into `VIEWS`.
    view: Cell<usize>,
    apps: Vec<App>,
    matcher: RefCell<Matcher>,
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

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        let list = gtk::ListView::new(Some(selection.clone()), Some(row_factory()));
        list.set_single_click_activate(true);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(LIST_HEIGHT)
            .child(&list)
            .build();
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("frame");
        // Children are clipped to the rounded corners.
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.append(&bar);
        frame.append(&scroller);
        window.set_child(Some(&frame));

        let launcher = Rc::new(Self {
            window,
            entry,
            chip,
            scroller,
            list,
            store,
            selection,
            view: Cell::new(0),
            apps: apps::load(),
            matcher: RefCell::new(Matcher::new(Config::DEFAULT)),
        });
        launcher.connect();
        launcher.refresh();
        launcher
    }

    fn connect(self: &Rc<Self>) {
        let this = self.clone();
        self.entry.connect_changed(move |_| this.changed());
        let this = self.clone();
        self.list
            .connect_activate(move |_, position| this.activate(position));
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
        self.set_view(view);
        self.entry.set_text(query);
        self.window.set_visible(true);
        self.window.present();
        self.entry.grab_focus();
        self.entry.set_position(-1);
    }

    /// Hides the window; the next show starts on a clean root search.
    fn hide(self: &Rc<Self>) {
        self.window.set_visible(false);
        self.set_view(0);
        // Each map builds a new swapchain and rows; glibc keeps what they
        // freed unless asked to hand it back.
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), || unsafe {
            libc::malloc_trim(0);
        });
    }

    fn set_view(self: &Rc<Self>, view: usize) {
        self.view.set(view);
        self.chip.set_text(VIEWS[view].title);
        self.chip.set_visible(view != 0);
        if self.entry.text().is_empty() {
            self.refresh();
        } else {
            self.entry.set_text("");
        }
    }

    fn changed(self: &Rc<Self>) {
        let text = self.entry.text();
        if self.view.get() == 0
            && let Some((view, rest)) = views::split_prefix(&text)
        {
            // Not from inside the field's own signal.
            let (this, rest) = (self.clone(), rest.to_string());
            glib::idle_add_local_once(move || {
                this.set_view(view);
                this.entry.set_text(&rest);
                this.entry.set_position(-1);
            });
            return;
        }
        self.refresh();
    }

    /// Lists what the view finds for the query.
    fn refresh(&self) {
        let text = self.entry.text();
        let view = &VIEWS[self.view.get()];
        let rows = if self.view.get() == 0 && text == ":" {
            view_rows()
        } else if text.is_empty() && !view.lists_when_empty {
            Vec::new()
        } else {
            self.app_rows(&text)
        };
        // Compact: the field alone until something is typed. A shown window
        // does not resize to new content by itself; asking the surface for a
        // new layout does, in place, where hiding and showing it again blinks.
        let full = !text.is_empty() || view.lists_when_empty;
        if self.scroller.get_visible() != full {
            self.scroller.set_visible(full);
            if let Some(surface) = self.window.surface() {
                surface.request_layout();
            }
        }
        let objects: Vec<glib::BoxedAnyObject> =
            rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &objects);
        if !objects.is_empty() {
            self.selection.set_selected(0);
            self.list.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
    }

    /// Apps by fuzzy score, the name counting twice the rest; by name when
    /// nothing is typed.
    fn app_rows(&self, query: &str) -> Vec<Row> {
        let mut found: Vec<(u32, usize)> = if query.trim().is_empty() {
            (0..self.apps.len()).map(|i| (0, i)).collect()
        } else {
            let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
            let mut matcher = self.matcher.borrow_mut();
            let mut buf = Vec::new();
            let mut found: Vec<(u32, usize)> = self
                .apps
                .iter()
                .enumerate()
                .filter_map(|(i, app)| {
                    let name = pattern
                        .score(Utf32Str::new(&app.name, &mut buf), &mut matcher)
                        .map(|s| s * 2);
                    let rest = pattern.score(Utf32Str::new(&app.haystack, &mut buf), &mut matcher);
                    name.max(rest).map(|score| (score, i))
                })
                .collect();
            // Ties keep the apps' name order.
            found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            found.truncate(MAX_ROWS);
            found
        };
        found
            .drain(..)
            .map(|(_, i)| {
                let app = &self.apps[i];
                Row {
                    title: app.name.clone(),
                    subtitle: app.subtitle.clone(),
                    icon: app.icon.clone(),
                    action: Action::Launch(i),
                }
            })
            .collect()
    }

    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        if key == gdk::Key::Escape {
            self.hide();
        } else if key == gdk::Key::Down || ctrl && (key == gdk::Key::j || key == gdk::Key::n) {
            self.step(1);
        } else if key == gdk::Key::Up || ctrl && (key == gdk::Key::k || key == gdk::Key::p) {
            self.step(-1);
        } else if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
            self.activate(self.selection.selected());
        } else if key == gdk::Key::BackSpace && self.entry.text().is_empty() && self.view.get() != 0
        {
            self.set_view(0);
        } else {
            return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
    }

    fn step(&self, by: i32) {
        let count = self.store.n_items();
        if count == 0 {
            return;
        }
        let current = self.selection.selected();
        let next = if current == gtk::INVALID_LIST_POSITION {
            0
        } else {
            (current as i64 + by as i64).clamp(0, count as i64 - 1) as u32
        };
        self.selection.set_selected(next);
        self.list.scroll_to(next, gtk::ListScrollFlags::NONE, None);
    }

    fn activate(self: &Rc<Self>, position: u32) {
        let Some(object) = self
            .store
            .item(position)
            .and_downcast::<glib::BoxedAnyObject>()
        else {
            return;
        };
        let action = object.borrow::<Row>().action;
        match action {
            Action::Launch(i) => {
                if let Err(error) = self.apps[i].launch(if daemon::renderer_was_chosen() {
                    // The renderer chosen for this window is not the app's.
                    &["GSK_RENDERER"]
                } else {
                    &[]
                }) {
                    eprintln!("rn: cannot start {}: {error}", self.apps[i].name);
                }
                self.hide();
            }
            Action::OpenView(view) => self.set_view(view),
        }
    }

    /// The window's size now, for `rn mem`.
    pub fn size(&self) -> String {
        let surface = self
            .window
            .surface()
            .map(|s| format!("{}x{}", s.width(), s.height()))
            .unwrap_or_default();
        format!(
            "window {}x{}, surface {surface}, list shown {}",
            self.window.width(),
            self.window.height(),
            self.scroller.get_visible()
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
                icon: "view-list-symbolic".into(),
                action: Action::OpenView(i),
            })
        })
        .collect()
}

fn row_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let icon = gtk::Image::new();
        icon.set_pixel_size(ICON_SIZE);
        let label = |class: &str| {
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.add_css_class(class);
            label
        };
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_valign(gtk::Align::Center);
        text.append(&label("title"));
        text.append(&label("subtitle"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&icon);
        row.append(&text);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(object), Some(row)) = (
            item.item().and_downcast::<glib::BoxedAnyObject>(),
            item.child(),
        ) else {
            return;
        };
        let data = object.borrow::<Row>();
        let icon = row.first_child().and_downcast::<gtk::Image>();
        let title = icon
            .as_ref()
            .and_then(|i| i.next_sibling())
            .and_then(|text| text.first_child())
            .and_downcast::<gtk::Label>();
        let subtitle = title
            .as_ref()
            .and_then(|t| t.next_sibling())
            .and_downcast::<gtk::Label>();
        let (Some(icon), Some(title), Some(subtitle)) = (icon, title, subtitle) else {
            return;
        };
        if data.icon.starts_with('/') {
            icon.set_from_file(Some(&data.icon));
        } else {
            icon.set_icon_name(Some(&data.icon));
        }
        title.set_text(&data.title);
        subtitle.set_text(&data.subtitle);
        subtitle.set_visible(!data.subtitle.is_empty());
    });
    factory
}
