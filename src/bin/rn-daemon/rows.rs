//! The result list: a pool of row widgets reused for every query. A row is
//! made once, the first time that many results are shown, and afterwards
//! only its texts and icon change, and only when they differ. GTK's
//! `ListView` rebuilds a widget for every row on every change, which cost
//! 10-15 ms per key press here; this costs well under one.

use gtk4::prelude::*;
use gtk4::{self as gtk, gio, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const ICON_SIZE: i32 = 32;
/// Icons loaded from files, kept by path; cleared when it grows past this.
const ICON_CACHE_MAX: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    /// A name in the icon theme.
    Name(String),
    /// An image file, as some desktop entries give.
    Path(String),
    /// A file or directory found by search: its type's icon.
    File { path: String, is_dir: bool },
}

#[derive(Debug, Clone)]
pub enum Action {
    /// Starts `apps[i]`.
    Launch(usize),
    /// Switches to `VIEWS[i]`.
    OpenView(usize),
    /// Opens a file or directory.
    OpenPath(String),
    /// Copies clipboard entry `id` back.
    Clip(i64),
    /// Copies `main`, or `alt` with Ctrl.
    Copy { main: String, alt: String },
    /// Shown only, as a calculator error.
    Nothing,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub title: String,
    pub subtitle: String,
    pub icon: Icon,
    /// Right-aligned: a time, a kind.
    pub accessory: String,
    pub action: Action,
}

/// Called with the new selection.
type OnSelect = Box<dyn Fn(Option<usize>)>;

struct Slot {
    row: gtk::ListBoxRow,
    icon: gtk::Image,
    title: gtk::Label,
    subtitle: gtk::Label,
    accessory: gtk::Label,
    shown_icon: RefCell<Option<Icon>>,
}

pub struct RowList {
    pub scroller: gtk::ScrolledWindow,
    list: gtk::ListBox,
    slots: RefCell<Vec<Slot>>,
    rows: RefCell<Vec<Row>>,
    selected: Cell<Option<usize>>,
    icons: RefCell<HashMap<String, gtk::IconPaintable>>,
    on_select: RefCell<Option<OnSelect>>,
}

impl RowList {
    pub fn new() -> Rc<Self> {
        let list = gtk::ListBox::new();
        list.add_css_class("rows");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_activate_on_single_click(true);
        list.set_valign(gtk::Align::Start);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&list)
            .build();
        Rc::new(Self {
            scroller,
            list,
            slots: RefCell::default(),
            rows: RefCell::default(),
            selected: Cell::new(None),
            icons: RefCell::default(),
            on_select: RefCell::default(),
        })
    }

    /// `activate(i)` on a click on row `i`.
    pub fn connect_activate(&self, activate: impl Fn(usize) + 'static) {
        self.list
            .connect_row_activated(move |_, row| activate(row.index().max(0) as usize));
    }

    /// `changed(selected)` whenever the selection moves.
    pub fn connect_selected(&self, changed: impl Fn(Option<usize>) + 'static) {
        *self.on_select.borrow_mut() = Some(Box::new(changed));
    }

    pub fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    pub fn action(&self, i: usize) -> Option<Action> {
        self.rows.borrow().get(i).map(|r| r.action.clone())
    }

    /// Title, subtitle and accessory of each row shown.
    pub fn texts(&self) -> Vec<[String; 3]> {
        self.rows
            .borrow()
            .iter()
            .map(|r| [r.title.clone(), r.subtitle.clone(), r.accessory.clone()])
            .collect()
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected.get()
    }

    /// Shows `rows`. The first is selected and the list scrolled to the top,
    /// unless `keep_selection` and the selected row still exists (results
    /// added below what is shown).
    pub fn set(&self, rows: Vec<Row>, keep_selection: bool) {
        let mut slots = self.slots.borrow_mut();
        while slots.len() < rows.len() {
            let slot = self.make_slot();
            self.list.append(&slot.row);
            slots.push(slot);
        }
        let shown_before = self.rows.borrow().len();
        for (slot, row) in slots.iter().zip(&rows) {
            set_text(&slot.title, &row.title);
            set_text(&slot.subtitle, &row.subtitle);
            slot.subtitle.set_visible(!row.subtitle.is_empty());
            set_text(&slot.accessory, &row.accessory);
            if slot.shown_icon.borrow().as_ref() != Some(&row.icon) {
                self.set_icon(&slot.icon, &row.icon);
                *slot.shown_icon.borrow_mut() = Some(row.icon.clone());
            }
            slot.row.set_visible(true);
        }
        for slot in slots
            .iter()
            .skip(rows.len())
            .take(shown_before.saturating_sub(rows.len()))
        {
            slot.row.set_visible(false);
        }
        drop(slots);
        let count = rows.len();
        *self.rows.borrow_mut() = rows;
        let keep = keep_selection && self.selected.get().is_some_and(|i| i < count);
        if !keep {
            self.select(if count == 0 { None } else { Some(0) });
            self.scroller.vadjustment().set_value(0.0);
        }
    }

    pub fn select(&self, index: Option<usize>) {
        let slots = self.slots.borrow();
        if let Some(old) = self.selected.get().and_then(|i| slots.get(i)) {
            old.row.remove_css_class("selected");
        }
        self.selected.set(index);
        if let Some(slot) = index.and_then(|i| slots.get(i)) {
            slot.row.add_css_class("selected");
            self.scroll_to(&slot.row);
        }
        drop(slots);
        if let Some(changed) = self.on_select.borrow().as_ref() {
            changed(index);
        }
    }

    /// Moves the selection `by` rows, staying within the list.
    pub fn step(&self, by: i32) {
        let count = self.len();
        if count == 0 {
            return;
        }
        let next = match self.selected.get() {
            None => 0,
            Some(i) => (i as i64 + by as i64).clamp(0, count as i64 - 1) as usize,
        };
        self.select(Some(next));
    }

    fn scroll_to(&self, row: &gtk::ListBoxRow) {
        let Some(bounds) = row.compute_bounds(&self.list) else {
            return;
        };
        let adjustment = self.scroller.vadjustment();
        let (top, bottom) = (bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
        let page = adjustment.page_size();
        if top < adjustment.value() {
            adjustment.set_value(top);
        } else if bottom > adjustment.value() + page {
            adjustment.set_value(bottom - page);
        }
    }

    fn make_slot(&self) -> Slot {
        let icon = gtk::Image::new();
        icon.set_pixel_size(ICON_SIZE);
        let label = |class: &str| {
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.add_css_class(class);
            label
        };
        let (title, subtitle, accessory) = (label("title"), label("subtitle"), label("accessory"));
        accessory.set_xalign(1.0);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        text.append(&title);
        text.append(&subtitle);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        content.append(&icon);
        content.append(&text);
        content.append(&accessory);
        let row = gtk::ListBoxRow::new();
        row.set_focusable(false);
        row.set_child(Some(&content));
        Slot {
            row,
            icon,
            title,
            subtitle,
            accessory,
            shown_icon: RefCell::new(None),
        }
    }

    fn set_icon(&self, image: &gtk::Image, icon: &Icon) {
        match icon {
            Icon::Name(name) => image.set_icon_name(Some(name)),
            Icon::Path(path) => {
                let mut icons = self.icons.borrow_mut();
                if icons.len() >= ICON_CACHE_MAX && !icons.contains_key(path) {
                    icons.clear();
                }
                // Loaded and scaled by GTK when first drawn, not here.
                let paintable = icons
                    .entry(path.clone())
                    .or_insert_with(|| {
                        gtk::IconPaintable::for_file(&gio::File::for_path(path), ICON_SIZE, 1)
                    })
                    .clone();
                image.set_paintable(Some(&paintable));
            }
            Icon::File { is_dir: true, .. } => image.set_icon_name(Some("folder")),
            Icon::File { path, .. } => {
                let (content_type, _) = gio::content_type_guess(Some(path.as_str()), None);
                image.set_from_gicon(&gio::content_type_get_icon(&content_type));
            }
        }
    }
}

fn set_text(label: &gtk::Label, text: &str) {
    if label.text() != text {
        label.set_text(text);
    }
}
