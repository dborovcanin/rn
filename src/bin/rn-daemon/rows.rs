//! The result list: a pool of row widgets reused for every query. A row is
//! made once, the first time that many results are shown, and afterwards
//! only its texts and icon change, and only when they differ. GTK's
//! `ListView` rebuilds a widget for every row on every change, which cost
//! 10-15 ms per key press here; this costs well under one.

use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib, pango};
use rn::clipboard::Edit as ClipEdit;
use rn::rank::Ranker;
use rn::theme::Color;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use tools::{OnTool, Tools};

use crate::{favicons, icons};

mod tools;
pub use tools::Tool;

const ICON_SIZE: i32 = 32;
/// In a list of actions.
const MENU_ICON_SIZE: i32 = 18;
/// Favicons kept by entry; cleared when it grows past this.
const ICON_CACHE_MAX: usize = 256;
/// Enough pooled slots to reopen any built-in search view.
const RETAINED_SLOTS: usize = 100;
/// Rows given widgets at first, and added each time the selection or the
/// scroll nears the last of them: GTK lays out and draws every one on each
/// change, seen or not. A list of 2000 held up typing by 100 ms and more,
/// and 100 rows still took 30 ms to draw, two frames, where 24 take 10.
const PAGE: usize = 24;
/// The selection this close to the last row with widgets adds a page.
const PAGE_AHEAD: usize = 8;
/// Lines a long translation wraps to before it is cut, and an item of the
/// planner.
const TRANSLATION_LINES: i32 = 6;
const ITEM_LINES: i32 = 3;
pub const PINNED_STAR: char = '★';

#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    /// A name in the icon theme.
    Name(String),
    /// A clipboard link with a favicon when one is available.
    ClipboardLink(i64),
    /// An image file, as some desktop entries give.
    Path(String),
    /// A file or directory found by search: its type's icon.
    File {
        path: String,
        is_dir: bool,
        executable: bool,
    },
    /// Text drawn at icon size: an emoji.
    Glyph(String),
    Swatch([u8; 3]),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Runs the `!` command typed.
    Command,
    /// Puts this command of the shell's history after `!`, to edit or run.
    Recall(String),
    /// The `!` command typed, in a terminal.
    CommandTerminal,
    Terminal(String),
    RunOnFile {
        script: std::path::PathBuf,
        path: String,
    },
    Secondary(Box<Action>),
    /// Desktop ID, stable across application rescans.
    Launch(String),
    /// Switches to `VIEWS[i]`.
    OpenView(usize),
    /// Opens a file or directory. A `program` (an executable no app
    /// starts) runs on Shift+Return, where others open a terminal.
    OpenPath {
        path: String,
        is_dir: bool,
        program: bool,
    },
    /// Runs the program at this path, detached.
    RunProgram(String),
    /// Copies clipboard entry `id` back.
    Clip(i64),
    /// Pins or deletes clipboard entry `id`.
    EditClip(i64, ClipEdit),
    /// Pauses or resumes clipboard recording.
    ToggleRecording,
    /// Copies this emoji and counts the pick.
    Emoji(String),
    /// Copies `main`, or `alt` with Ctrl.
    Copy {
        main: String,
        alt: String,
    },
    /// Copies this translation, the row's title.
    Translation(String),
    /// Runs the script of this name.
    Script(String),
    /// Shows the view of the script of this name.
    OpenScript(String),
    /// `script select <value>` for the script whose view is shown.
    Select(String),
    Countdown(String),
    /// Opens a web page in the browser.
    OpenUrl(String),
    /// Shows the view of web search engine `i`.
    OpenEngine(usize),
    /// Shows the forecast for the `i`th place found for the query.
    WeatherPlace(usize),
    /// Shows the forecast for this place, typed into `w:`.
    ShowPlace(String),
    /// Root: opens `f:` for the query. `f:`: lists the next page of files.
    MoreFiles,
    /// Shows the quick action menu of this name.
    OpenQuick(String),
    /// Runs the `i`th action of the quick action menu shown, after asking
    /// when it has a `warning`.
    Quick(usize),
    /// A quick action whose app or script is missing.
    Unavailable,
    /// What is typed in the calendar: Return adds or saves it, or opens the
    /// day it names.
    Typed,
    /// An item of the planner on this day; a `done` one is dimmed.
    Item {
        id: i64,
        day: chrono::NaiveDate,
        done: bool,
    },
    /// Edits the longer text of this item.
    ItemDetails(i64, chrono::NaiveDate),
    ChangeItem {
        id: i64,
        day: chrono::NaiveDate,
        change: ItemChange,
    },
    /// Shown only, as a calculator error.
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ItemChange {
    Done(bool),
    /// Shows a reminder again in this many minutes.
    Snooze(i64),
    /// Leaves its day out of a repeat; asks first.
    Skip,
    /// Asks first.
    Delete,
}

impl Action {
    pub fn shift_return(&self, files_pending: bool) -> Option<Self> {
        match self {
            Self::OpenPath {
                program: true,
                path,
                ..
            } => (!files_pending).then(|| Self::RunProgram(path.clone())),
            Self::OpenPath { path, .. } => Some(Self::Terminal(path.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    pub title: String,
    pub subtitle: String,
    pub icon: Icon,
    /// Right-aligned: a time, a kind.
    pub accessory: String,
    pub action: Action,
    /// Drawn as a card instead of a line; title and subtitle stay for
    /// `rn rows`.
    pub card: Option<Card>,
}

impl rn::rank::Item for Row {
    fn name(&self) -> &str {
        &self.title
    }

    fn haystack(&self) -> &str {
        &self.subtitle
    }
}

/// A calculation: `from` on the left, `to` on the right, an arrow between.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub heading: String,
    pub from: String,
    pub from_label: String,
    pub to: String,
    pub to_label: String,
}

/// The headings above a list's groups of rows. They are no rows themselves:
/// the first one keeps its place while what is under it changes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Headings {
    #[default]
    None,
    /// One above all rows.
    All(&'static str),
    /// Root's: calculations, then "Results" and "Files" with their numbers.
    Results,
    /// So many rows without one, then so many overdue, then what is to come.
    Agenda(usize, usize),
}

impl Headings {
    /// The first row of each group with its heading. `unlisted` results
    /// matched past those in `rows`; `files` did in all, 0 if not known.
    fn sections(self, rows: &[Row], unlisted: usize, files: usize) -> Vec<(usize, String)> {
        let name = |row: &Row| match row.action {
            Action::OpenPath { .. } | Action::MoreFiles => "Files",
            Action::Copy { .. } | Action::Nothing => "Calculator",
            _ => "Results",
        };
        match self {
            _ if rows.is_empty() => Vec::new(),
            Self::None => Vec::new(),
            Self::All(name) => vec![(0, name.into())],
            Self::Agenda(first, overdue) => {
                let to_come = first + overdue;
                let mut sections = Vec::new();
                if overdue > 0 {
                    sections.push((first, "Overdue".into()));
                }
                if to_come < rows.len() {
                    sections.push((to_come, "To come".into()));
                }
                sections
            }
            Self::Results => {
                let mut sections = Vec::new();
                let mut start = 0;
                for group in rows.chunk_by(|a, b| name(a) == name(b)) {
                    match name(&group[0]) {
                        // A card has the heading in it.
                        _ if group[0].card.is_some() => {}
                        "Results" => {
                            let count = group.len() + unlisted;
                            sections.push((start, format!("Results ({count})")));
                        }
                        "Files" if files > 0 => sections.push((start, format!("Files ({files})"))),
                        name => sections.push((start, name.into())),
                    }
                    start += group.len();
                }
                sections
            }
        }
    }
}

/// A card's widgets, made for a slot the first time it shows one.
struct CardSlot {
    root: gtk::Box,
    heading: gtk::Label,
    from: gtk::Label,
    from_label: gtk::Label,
    to: gtk::Label,
    to_label: gtk::Label,
}

/// Makes the next so many rows of a long list, fewer only at its end.
pub type More = Box<dyn FnMut(usize) -> Vec<Row>>;

/// Called with the new selection.
type OnSelect = Box<dyn Fn(Option<usize>)>;

struct Slot {
    row: gtk::ListBoxRow,
    /// The line: icon, texts, accessory.
    line: gtk::Box,
    card: RefCell<Option<CardSlot>>,
    icon: gtk::Image,
    /// Shown in place of `icon` for `Icon::Glyph`.
    glyph: gtk::Label,
    title: gtk::Label,
    subtitle: gtk::Label,
    accessory: gtk::Label,
    /// In a menu, the accessory's keys, each as a cap.
    keys: Option<gtk::Box>,
    pinned_star: RefCell<Option<gtk::Label>>,
    shown_icon: RefCell<Option<Icon>>,
}

pub struct RowList {
    /// Lists actions: smaller, with keys for accessories.
    menu: bool,
    pub scroller: gtk::ScrolledWindow,
    list: gtk::ListBox,
    /// In place of rows, when there are none.
    empty: gtk::Label,
    slots: RefCell<Vec<Slot>>,
    rows: RefCell<Vec<Row>>,
    /// Those that follow `rows`, which are made a page before they get slots.
    more: RefCell<Option<More>>,
    /// How many of `rows`, from the first, have a slot filled.
    filled: Cell<usize>,
    /// A page is about to be added.
    growing: Cell<bool>,
    selected: Cell<Option<usize>>,
    headings: Cell<Headings>,
    /// Results past those listed, and every file found (see `set_counts`).
    counts: Cell<(usize, usize)>,
    /// The headings of `rows`, shared with the list's header function.
    sections: Rc<RefCell<Vec<(usize, String)>>>,
    favicons: RefCell<HashMap<i64, gdk::MemoryTexture>>,
    on_select: RefCell<Option<OnSelect>>,
    tools: OnceCell<Tools>,
    on_tool: OnceCell<(Weak<Self>, OnTool)>,
}

impl RowList {
    pub fn new() -> Rc<Self> {
        Self::build(false)
    }

    /// A list of actions, each accessory the keys for it, as `Ctrl+C`.
    pub fn menu() -> Rc<Self> {
        Self::build(true)
    }

    fn build(menu: bool) -> Rc<Self> {
        let list = gtk::ListBox::new();
        list.add_css_class("rows");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_activate_on_single_click(true);
        list.set_valign(gtk::Align::Start);
        let empty = gtk::Label::new(None);
        empty.add_css_class("rows-empty");
        empty.set_wrap(true);
        empty.set_visible(false);
        list.set_placeholder(Some(&empty));
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&list)
            .build();
        let this = Rc::new(Self {
            menu,
            scroller,
            list,
            empty,
            slots: RefCell::default(),
            rows: RefCell::default(),
            more: RefCell::default(),
            filled: Cell::new(0),
            growing: Cell::new(false),
            selected: Cell::new(None),
            headings: Cell::default(),
            counts: Cell::default(),
            sections: Rc::default(),
            favicons: RefCell::default(),
            on_select: RefCell::default(),
            tools: OnceCell::new(),
            on_tool: OnceCell::new(),
        });
        let adjustment = this.scroller.vadjustment();
        let me = Rc::downgrade(&this);
        adjustment.connect_value_changed(move |_| {
            if let Some(this) = me.upgrade() {
                this.grow_near_end();
            }
        });
        // The list or the window was laid out at a new height.
        let me = Rc::downgrade(&this);
        adjustment.connect_changed(move |_| {
            if let Some(this) = me.upgrade() {
                this.grow_near_end();
            }
        });
        this
    }

    fn needs_page(&self) -> bool {
        let adjustment = self.scroller.vadjustment();
        let page = adjustment.page_size();
        self.filled.get() < self.len()
            && page > 0.0
            && adjustment.value() + 1.5 * page >= adjustment.upper()
    }

    /// Adds a page once less than half a screen of rows is left below: early
    /// enough not to wait there, yet the end can be reached. Later, since this
    /// may be called while GTK lays the list out.
    fn grow_near_end(self: &Rc<Self>) {
        if !self.needs_page() || self.growing.replace(true) {
            return;
        }
        let me = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = me.upgrade() {
                this.add_page();
            }
        });
    }

    fn add_page(&self) {
        self.growing.set(false);
        // A new query or a scroll back up may have intervened.
        if self.needs_page() {
            self.fill_to(self.filled.get() + PAGE);
        }
    }

    /// Fills slots for the rows up to `end`, those past `filled` only.
    fn fill_to(&self, end: usize) {
        self.make_to(end + 1);
        let rows = self.rows.borrow();
        let (from, end) = (self.filled.get(), end.min(rows.len()));
        if end <= from {
            return;
        }
        self.fill(&rows, from, end);
        self.filled.set(end);
    }

    /// Makes the rows up to `end` that a long list still has to make.
    pub fn make_to(&self, end: usize) {
        let missing = end.saturating_sub(self.len());
        let made = match self.more.borrow_mut().as_mut() {
            Some(more) if missing > 0 => more(missing),
            _ => return,
        };
        let mut rows = self.rows.borrow_mut();
        rows.extend(made);
        self.regroup(&rows);
    }

    /// `activate(i)` on a click on row `i`.
    pub fn connect_activate(&self, activate: impl Fn(usize) + 'static) {
        self.list
            .connect_row_activated(move |_, row| activate(row.index().max(0) as usize));
    }

    /// `clicked(row)` with the right mouse button.
    pub fn connect_right_click(&self, clicked: impl Fn(usize) + 'static) {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY);
        let (click, list) = (click.build(), self.list.downgrade());
        click.connect_pressed(move |_, _, _, y| {
            let row = list.upgrade().and_then(|list| list.row_at_y(y as i32));
            if let Some(row) = row {
                clicked(row.index().max(0) as usize);
            }
        });
        self.list.add_controller(click);
    }

    /// `changed(selected)` whenever the selection moves.
    pub fn connect_selected(&self, changed: impl Fn(Option<usize>) + 'static) {
        *self.on_select.borrow_mut() = Some(Box::new(changed));
    }

    /// The headings for the rows set from now on; those shown keep theirs.
    pub fn set_headings(&self, headings: Headings) {
        self.headings.set(headings);
    }

    /// For the headings: how many results matched past those listed, and how
    /// many files did in all; without it the last number of files stays.
    pub fn set_counts(&self, unlisted: usize, files: Option<usize>) {
        let files = files.unwrap_or(self.counts.get().1);
        self.counts.set((unlisted, files));
    }

    /// Shows the headings again, after `set_counts`.
    pub fn update_headings(&self) {
        self.regroup(&self.rows.borrow());
    }

    /// Shows the headings for `rows`. A list without any has no header
    /// function: GTK calls it for each row that comes or goes.
    fn regroup(&self, rows: &[Row]) {
        let (unlisted, files) = self.counts.get();
        let sections = self.headings.get().sections(rows, unlisted, files);
        if *self.sections.borrow() == sections {
            return;
        }
        let (had, has) = (!self.sections.borrow().is_empty(), !sections.is_empty());
        self.sections.replace(sections);
        match (had, has) {
            (true, true) => self.list.invalidate_headers(),
            (_, false) => self.list.unset_header_func(),
            (false, true) => {
                let sections = self.sections.clone();
                self.list
                    .set_header_func(move |row, _| set_heading(row, &sections.borrow()));
            }
        }
    }

    /// The headings shown.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn heading_texts(&self) -> Vec<String> {
        let sections = self.sections.borrow();
        sections.iter().map(|(_, text)| text.clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    /// What to say while there are no rows; nothing by default.
    pub fn set_empty_text(&self, text: &str) {
        set_text(&self.empty, text);
        self.empty.set_visible(!text.is_empty());
    }

    /// How many files and other results are listed, and whether a row offers
    /// more files.
    pub fn count(&self) -> (usize, usize, bool) {
        let (mut files, mut others, mut more) = (0, 0, false);
        for row in self.rows.borrow().iter() {
            match row.action {
                Action::OpenPath { .. } => files += 1,
                Action::MoreFiles => more = true,
                Action::Nothing => {}
                _ => others += 1,
            }
        }
        (files, others, more)
    }

    /// Shows the rows' icons again, from a new icon theme.
    pub fn reload_icons(&self) {
        for (slot, row) in self.slots.borrow().iter().zip(self.rows.borrow().iter()) {
            self.set_icon(slot, &row.icon);
            *slot.shown_icon.borrow_mut() = Some(row.icon.clone());
        }
        for slot in self.slots.borrow().iter().skip(self.rows.borrow().len()) {
            *slot.shown_icon.borrow_mut() = None;
        }
    }

    pub fn trim_unused(&self) {
        let keep = self.filled.get().max(RETAINED_SLOTS);
        let mut slots = self.slots.borrow_mut();
        if slots.len() > keep {
            for slot in slots.drain(keep..) {
                self.list.remove(&slot.row);
            }
        }
    }

    /// Lets go of all it shows, and of all but the first page's widgets.
    pub fn forget(&self) {
        self.set(Vec::new(), false);
        let mut slots = self.slots.borrow_mut();
        let from = slots.len().min(PAGE);
        for slot in slots.drain(from..) {
            self.list.remove(&slot.row);
        }
    }

    pub fn action(&self, i: usize) -> Option<Action> {
        self.rows.borrow().get(i).map(|r| r.action.clone())
    }

    pub fn title(&self, i: usize) -> Option<String> {
        self.rows.borrow().get(i).map(|r| r.title.clone())
    }

    /// The row whose accessory is `text`.
    pub fn with_accessory(&self, text: &str) -> Option<usize> {
        self.rows.borrow().iter().position(|r| r.accessory == text)
    }

    /// The file rows shown, with the one for more files.
    pub fn files(&self) -> Vec<Row> {
        let rows = self.rows.borrow();
        let files = rows
            .iter()
            .filter(|r| matches!(r.action, Action::OpenPath { .. } | Action::MoreFiles));
        files.cloned().collect()
    }

    /// A rescan can reorder rows, including a renamed app with the same
    /// desktop ID. Keep the selected action wherever it moved.
    pub fn set_results(&self, rows: Vec<Row>, keep: bool) {
        let selected = if keep {
            self.selected()
                .and_then(|i| same_action(&self.rows.borrow(), i, &rows))
        } else {
            None
        };
        self.set(rows, selected.is_some());
        if selected.is_some() && selected != self.selected() {
            self.select(selected);
        }
    }

    /// `set_results` for a countdown's rows, which go away on their own. In
    /// place of a selected row that is gone the nearest countdown left is
    /// selected, else the nearest row; true when that happened.
    pub fn set_countdowns(&self, rows: Vec<Row>) -> bool {
        let old = self.selected().filter(|&i| i < self.len());
        let kept = old.and_then(|i| same_action(&self.rows.borrow(), i, &rows));
        let moved = old.is_some() && kept.is_none();
        let next = kept.or_else(|| nearest_countdown(&rows, old?));
        self.set(rows, true);
        if next.is_some() && next != self.selected() {
            self.select(next);
        }
        moved
    }

    pub fn visible_clipboard_links(&self) -> Vec<i64> {
        let adjustment = self.scroller.vadjustment();
        let top = adjustment.value();
        let bottom = top + adjustment.page_size();
        let favicons = self.favicons.borrow();
        self.slots
            .borrow()
            .iter()
            .zip(self.rows.borrow().iter())
            .take(self.filled.get())
            .filter_map(|(slot, row)| {
                let Icon::ClipboardLink(id) = row.icon else {
                    return None;
                };
                if favicons.contains_key(&id) {
                    return None;
                }
                let bounds = slot.row.compute_bounds(&self.list)?;
                ((bounds.y() as f64) < bottom && ((bounds.y() + bounds.height()) as f64) > top)
                    .then_some(id)
            })
            .collect()
    }

    pub fn set_clipboard_favicon(&self, (id, pixels): favicons::Found) {
        let rows = self.rows.borrow();
        let Some(index) = rows.iter().position(|r| r.icon == Icon::ClipboardLink(id)) else {
            return;
        };
        let mut favicons = self.favicons.borrow_mut();
        if favicons.contains_key(&id) {
            return;
        }
        if favicons.len() >= ICON_CACHE_MAX {
            favicons.clear();
        }
        let size = favicons::SIZE as i32;
        let texture = gdk::MemoryTexture::new(
            size,
            size,
            gdk::MemoryFormat::R8g8b8a8,
            &gtk::glib::Bytes::from_owned(pixels),
            size as usize * 4,
        );
        // A row without a slot yet takes it from the cache when filled.
        if index < self.filled.get() {
            let slot = &self.slots.borrow()[index];
            slot.icon.set_paintable(Some(&texture));
        }
        favicons.insert(id, texture);
    }

    /// Title, subtitle and accessory of each row shown.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn texts(&self) -> Vec<[String; 3]> {
        self.rows
            .borrow()
            .iter()
            .map(|r| {
                [
                    r.title.clone(),
                    r.subtitle.replace('\n', " / "),
                    r.accessory.clone(),
                ]
            })
            .collect()
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected.get()
    }

    /// A late calculator result takes the first slot. Preserve the item
    /// the user moved to if they already navigated away from the first row.
    pub fn prepend(&self, mut first: Vec<Row>) {
        let offset = first.len();
        let selected = self.selected.get().filter(|&i| i > 0);
        first.extend(self.rows.borrow().iter().cloned());
        self.set(first, false);
        if let Some(i) = selected {
            self.select(Some(i + offset));
        }
    }

    /// As `set`, for `rows` and then those that `more` makes, as many as are
    /// needed for now.
    pub fn set_long(&self, mut rows: Vec<Row>, mut more: More, keep_selection: bool) {
        let shown = if keep_selection { self.len() } else { 0 };
        let wanted = shown.max(PAGE + 1);
        rows.extend(more(wanted.saturating_sub(rows.len())));
        self.set(rows, keep_selection);
        self.more.replace(Some(more));
    }

    /// Shows `rows`. The first is selected and the list scrolled to the top,
    /// unless `keep_selection` and the selected row still exists (results
    /// added below what is shown).
    pub fn set(&self, rows: Vec<Row>, keep_selection: bool) {
        self.more.take();
        // Rows added below what is shown leave the pages added so far.
        let end = if keep_selection {
            self.filled.get().max(PAGE)
        } else {
            PAGE
        }
        .min(rows.len());
        // Before the rows: showing one asks for its heading.
        self.regroup(&rows);
        self.fill(&rows, 0, end);
        let filled_before = self.filled.replace(end);
        for slot in self.slots.borrow().iter().take(filled_before).skip(end) {
            slot.row.set_visible(false);
        }
        let count = rows.len();
        *self.rows.borrow_mut() = rows;
        let keep = keep_selection && self.selected.get().is_some_and(|i| i < count);
        if !keep {
            self.select(if count == 0 { None } else { Some(0) });
            self.scroller.vadjustment().set_value(0.0);
        }
        self.show_tools();
    }

    /// Shows `rows[from..end]` in their slots, making those missing.
    fn fill(&self, rows: &[Row], from: usize, end: usize) {
        let mut slots = self.slots.borrow_mut();
        while slots.len() < end {
            let slot = self.make_slot();
            self.list.append(&slot.row);
            slots.push(slot);
        }
        for (slot, row) in slots.iter().zip(rows).take(end).skip(from) {
            slot.row.set_opacity(match row.action {
                Action::Unavailable | Action::Item { done: true, .. } => 0.5,
                _ => 1.0,
            });
            if matches!(row.action, Action::Countdown(_)) {
                slot.row.add_css_class("countdown");
            } else {
                slot.row.remove_css_class("countdown");
            }
            if matches!(
                row.action,
                Action::EditClip(_, ClipEdit::Delete)
                    | Action::ChangeItem {
                        change: ItemChange::Skip | ItemChange::Delete,
                        ..
                    }
            ) {
                slot.row.add_css_class("danger");
            } else {
                slot.row.remove_css_class("danger");
            }
            slot.show_card(row.card.as_ref());
            if row.card.is_some() {
                slot.row.set_visible(true);
                continue;
            }
            // These show in full, up to a point.
            let lines = match row.action {
                Action::Translation(_) => TRANSLATION_LINES,
                Action::Item { .. } | Action::Typed => ITEM_LINES,
                _ => -1,
            };
            if slot.title.lines() != lines {
                slot.title.set_wrap(lines > 0);
                slot.title.set_lines(lines);
                // When an item is due is worth more than the rest of its text.
                slot.accessory.set_ellipsize(match lines {
                    ITEM_LINES => pango::EllipsizeMode::None,
                    _ => pango::EllipsizeMode::End,
                });
            }
            let small = self.menu || lines == ITEM_LINES;
            slot.icon
                .set_pixel_size(if small { MENU_ICON_SIZE } else { ICON_SIZE });
            set_text(&slot.title, &row.title);
            if slot.title.attributes().is_some() {
                slot.title.set_attributes(None);
            }
            // The lines below an item's title start under its icon.
            let item = lines == ITEM_LINES && !self.menu;
            let about = match row.subtitle.contains('\n') {
                _ if !item => -1,
                // Pango counts them for each paragraph.
                true => 1,
                false => 2,
            };
            if slot.subtitle.lines() != about {
                slot.subtitle.set_wrap(item);
                slot.subtitle.set_lines(about);
                if item {
                    slot.icon.set_valign(gtk::Align::Start);
                    slot.accessory.set_valign(gtk::Align::Start);
                    slot.line.add_css_class("item");
                } else {
                    slot.icon.set_valign(gtk::Align::Fill);
                    slot.accessory.set_valign(gtk::Align::Center);
                    slot.line.remove_css_class("item");
                }
            }
            set_text(&slot.subtitle, &row.subtitle);
            // An app without a subtitle is as tall as the others, so rows
            // stay in place as the list changes; its name is centred.
            let single = row.subtitle.is_empty();
            let tall = !self.menu && matches!(row.action, Action::Launch(_));
            slot.subtitle.set_visible(!single || tall);
            if single && tall {
                slot.line.add_css_class("single");
            } else {
                slot.line.remove_css_class("single");
            }
            slot.set_accessory(row);
            if slot.shown_icon.borrow().as_ref() != Some(&row.icon) {
                self.set_icon(slot, &row.icon);
                *slot.shown_icon.borrow_mut() = Some(row.icon.clone());
            }
            slot.row.set_visible(true);
        }
    }

    pub fn highlight_clipboard(&self, query: &str, color: Color, ranker: &mut Ranker) {
        let channel = |shift| ((color.0 >> shift) & 0xffu32) as u16 * 257;
        for (slot, row) in self.slots.borrow().iter().zip(self.rows.borrow().iter()) {
            let ranges = ranker.match_ranges(&row.title, query);
            if ranges.is_empty() {
                slot.title.set_attributes(None);
                continue;
            }
            let style = pango::AttrList::new();
            for range in ranges {
                let mut attr =
                    pango::AttrColor::new_foreground(channel(16), channel(8), channel(0));
                attr.set_start_index(range.start as u32);
                attr.set_end_index(range.end as u32);
                style.insert(attr);
            }
            slot.title.set_attributes(Some(&style));
        }
    }

    pub fn select(&self, index: Option<usize>) {
        if let Some(i) = index.filter(|i| i + PAGE_AHEAD >= self.filled.get()) {
            self.fill_to(i + PAGE);
        }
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
        self.show_tools();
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
        self.end_hover();
        self.select(Some(next));
    }

    fn scroll_to(&self, row: &gtk::ListBoxRow) {
        let Some(bounds) = row.compute_bounds(&self.list) else {
            return;
        };
        let adjustment = self.scroller.vadjustment();
        // A group's first row brings its heading into view.
        let heading = row.header().and_then(|h| h.compute_bounds(&self.list));
        let top = heading.map_or(bounds.y(), |h| h.y().min(bounds.y())) as f64;
        let bottom = (bounds.y() + bounds.height()) as f64;
        let page = adjustment.page_size();
        if top < adjustment.value() {
            adjustment.set_value(top);
        } else if bottom > adjustment.value() + page {
            adjustment.set_value(bottom - page);
        }
    }

    fn make_slot(&self) -> Slot {
        let icon = gtk::Image::new();
        icon.set_pixel_size(if self.menu { MENU_ICON_SIZE } else { ICON_SIZE });
        let glyph = gtk::Label::new(None);
        glyph.add_css_class("glyph");
        glyph.set_size_request(ICON_SIZE, ICON_SIZE);
        glyph.set_visible(false);
        let label = |class: &str| {
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.add_css_class(class);
            label
        };
        let (title, subtitle, accessory) = (label("title"), label("subtitle"), label("accessory"));
        if self.menu {
            // A long name is cut rather than widening the menu.
            title.set_max_width_chars(1);
        }
        accessory.set_xalign(1.0);
        accessory.set_valign(gtk::Align::Center);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        text.append(&title);
        text.append(&subtitle);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        content.append(&icon);
        content.append(&glyph);
        content.append(&text);
        content.append(&accessory);
        let keys = self.menu.then(|| {
            accessory.set_visible(false);
            let keys = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            keys.set_valign(gtk::Align::Center);
            keys.add_css_class("keys");
            content.append(&keys);
            keys
        });
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.append(&content);
        let row = gtk::ListBoxRow::new();
        row.set_focusable(false);
        row.set_child(Some(&holder));
        Slot {
            row,
            line: content,
            card: RefCell::new(None),
            icon,
            glyph,
            title,
            subtitle,
            accessory,
            keys,
            pinned_star: RefCell::default(),
            shown_icon: RefCell::new(None),
        }
    }

    fn set_icon(&self, slot: &Slot, icon: &Icon) {
        let glyph = matches!(icon, Icon::Glyph(_) | Icon::Swatch(_));
        slot.icon.set_visible(!glyph);
        slot.glyph.set_visible(glyph);
        let image = &slot.icon;
        match icon {
            Icon::Glyph(text) => slot.glyph.set_text(text),
            Icon::Swatch([r, g, b]) => slot.glyph.set_markup(&format!(
                r##"<span foreground="#{r:02x}{g:02x}{b:02x}">■</span>"##
            )),
            // Themes without the symbolic icon may have the full one.
            Icon::Name(name) => match name.strip_suffix("-symbolic") {
                Some(full) => icons::set(image, &[name, full]),
                None => icons::set(image, &[name]),
            },
            Icon::ClipboardLink(id) => {
                if let Some(texture) = self.favicons.borrow().get(id) {
                    image.set_paintable(Some(texture));
                    return;
                }
                let html = icons::find(&["text-html"], ICON_SIZE, image.scale_factor());
                if html.is_none() || image.paintable() != html.map(|html| html.upcast()) {
                    icons::set(image, &["text-html"]);
                }
            }
            Icon::Path(path) => {
                let icon = icons::file(path.as_ref(), ICON_SIZE, image.scale_factor());
                image.set_paintable(Some(&icon));
            }
            Icon::File { is_dir: true, .. } => icons::set(image, &["folder"]),
            Icon::File {
                executable: true, ..
            } => icons::set(image, &["application-x-executable"]),
            Icon::File { path, .. } => {
                let (content_type, _) = gio::content_type_guess(Some(path.as_str()), None);
                icons::set_for_type(image, &content_type);
            }
        }
    }
}

impl Slot {
    fn set_accessory(&self, row: &Row) {
        if let Some(keys) = &self.keys {
            if self.accessory.text() != row.accessory {
                self.accessory.set_text(&row.accessory);
                while let Some(cap) = keys.first_child() {
                    keys.remove(&cap);
                }
                for key in row.accessory.split('+').filter(|key| !key.is_empty()) {
                    let cap = gtk::Label::new(Some(key));
                    cap.add_css_class("keycap");
                    keys.append(&cap);
                }
            }
            return;
        }
        let age = match row.action {
            Action::Clip(_) => row.accessory.strip_prefix(PINNED_STAR).map(str::trim_start),
            _ => None,
        };
        let mut star = self.pinned_star.borrow_mut();
        if let Some(star) = star.as_ref() {
            star.set_visible(age.is_some());
        } else if age.is_some() {
            // Centre each label independently so the taller star cannot
            // alter the age label's baseline. Only pinned rows need a box.
            let group = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            group.add_css_class("accessory");
            let label = gtk::Label::new(Some(&PINNED_STAR.to_string()));
            label.add_css_class("pinned-star");
            label.set_valign(gtk::Align::Center);
            let style = pango::AttrList::new();
            style.insert(pango::AttrFloat::new_scale(2.0));
            label.set_attributes(Some(&style));
            self.line.append(&group);
            self.line.remove(&self.accessory);
            self.accessory.remove_css_class("accessory");
            group.append(&label);
            group.append(&self.accessory);
            *star = Some(label);
        }
        set_text(&self.accessory, age.unwrap_or(&row.accessory));
    }

    /// Shows `card` in place of the line, or the line again for `None`.
    fn show_card(&self, card: Option<&Card>) {
        let mut slot = self.card.borrow_mut();
        let Some(card) = card else {
            if let Some(slot) = slot.as_ref().filter(|s| s.root.get_visible()) {
                slot.root.set_visible(false);
                self.line.set_visible(true);
                self.row.remove_css_class("card");
            }
            return;
        };
        let slot = slot.get_or_insert_with(|| {
            let built = CardSlot::new();
            if let Some(holder) = self.line.parent().and_downcast::<gtk::Box>() {
                holder.append(&built.root);
            }
            built
        });
        self.line.set_visible(false);
        slot.root.set_visible(true);
        self.row.add_css_class("card");
        set_text(&slot.heading, &card.heading);
        let markup = expression_markup(&card.from);
        if slot.from.label() != markup {
            slot.from.set_markup(&markup);
        }
        set_text(&slot.from_label, &card.from_label);
        set_text(&slot.to, &card.to);
        set_text(&slot.to_label, &card.to_label);
    }
}

impl CardSlot {
    fn new() -> Self {
        let value = || {
            let label = gtk::Label::new(None);
            label.add_css_class("card-value");
            label.set_ellipsize(pango::EllipsizeMode::Middle);
            label.set_max_width_chars(28);
            label.set_selectable(false);
            label
        };
        let pill = || {
            let label = gtk::Label::new(None);
            label.add_css_class("pill");
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_halign(gtk::Align::Center);
            label
        };
        let side = |value: &gtk::Label, pill: &gtk::Label| {
            let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
            side.set_valign(gtk::Align::Center);
            side.set_hexpand(true);
            side.append(value);
            side.append(pill);
            side
        };
        let (from, from_label, to, to_label) = (value(), pill(), value(), pill());
        let arrow = gtk::Label::new(Some("→"));
        arrow.add_css_class("card-arrow");
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for widget in [
            gtk::Separator::new(gtk::Orientation::Vertical).upcast::<gtk::Widget>(),
            arrow.upcast(),
            gtk::Separator::new(gtk::Orientation::Vertical).upcast(),
        ] {
            widget.set_halign(gtk::Align::Center);
            middle.append(&widget);
        }
        if let (Some(top), Some(bottom)) = (middle.first_child(), middle.last_child()) {
            top.set_vexpand(true);
            bottom.set_vexpand(true);
        }
        let body = gtk::CenterBox::new();
        body.add_css_class("calc");
        body.set_start_widget(Some(&side(&from, &from_label)));
        body.set_center_widget(Some(&middle));
        body.set_end_widget(Some(&side(&to, &to_label)));
        let heading = gtk::Label::new(None);
        heading.add_css_class("card-heading");
        heading.set_xalign(0.0);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.append(&heading);
        root.append(&body);
        Self {
            root,
            heading,
            from,
            from_label,
            to,
            to_label,
        }
    }
}

/// `text` as Pango markup with its operators dimmed, and the word between
/// the sides of a conversion: `12+12`, `5 ft to cm`.
fn expression_markup(text: &str) -> String {
    if let Some(word) = rn::calc::connector(text) {
        return format!(
            "{}<span alpha=\"55%\">{}</span>{}",
            operators_markup(&text[..word.start]),
            &text[word.clone()],
            operators_markup(&text[word.end..])
        );
    }
    operators_markup(text)
}

fn operators_markup(text: &str) -> String {
    let mut markup = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        match c {
            '+' | '-' | '*' | '/' | '^' | '%' | '×' | '÷' | '(' | ')' | '=' => {
                markup.push_str("<span alpha=\"55%\">");
                markup.push(c);
                markup.push_str("</span>");
            }
            '<' => markup.push_str("&lt;"),
            '>' => markup.push_str("&gt;"),
            '&' => markup.push_str("&amp;"),
            c => markup.push(c),
        }
    }
    markup
}

/// Gives `row` its heading of `sections`, or none.
fn set_heading(row: &gtk::ListBoxRow, sections: &[(usize, String)]) {
    let index = row.index().max(0) as usize;
    let header = row.header();
    let Some((_, text)) = sections.iter().find(|(start, _)| *start == index) else {
        // Setting none over none still lays the row out again.
        if header.is_some() {
            row.set_header(gtk::Widget::NONE);
        }
        return;
    };
    if let Some(label) = header.and_downcast::<gtk::Label>() {
        set_text(&label, text);
        return;
    }
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("section");
    if index > 0 {
        label.add_css_class("later");
    }
    row.set_header(Some(&label));
}

fn set_text(label: &gtk::Label, text: &str) {
    if label.text() != text {
        label.set_text(text);
    }
}

/// Where the action of `old[i]` is in `new`. Of several rows with the same
/// action it is the one as far along among them, or the last left.
fn same_action(old: &[Row], i: usize, new: &[Row]) -> Option<usize> {
    let action = &old.get(i)?.action;
    let nth = old[..i].iter().filter(|r| r.action == *action).count();
    let same = new.iter().enumerate().filter(|(_, r)| r.action == *action);
    same.map(|(j, _)| j).take(nth + 1).last()
}

/// The countdown closest to where row `i` was, else the row there now.
fn nearest_countdown(rows: &[Row], i: usize) -> Option<usize> {
    let countdowns = (0..rows.len()).filter(|&j| matches!(rows[j].action, Action::Countdown(_)));
    countdowns
        .min_by_key(|j| j.abs_diff(i))
        .or_else(|| Some(i.min(rows.len().checked_sub(1)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(actions: &[Action]) -> Vec<Row> {
        let row = |action: &Action| Row {
            title: String::new(),
            subtitle: String::new(),
            icon: Icon::Name(String::new()),
            accessory: String::new(),
            action: action.clone(),
            card: None,
        };
        actions.iter().map(row).collect()
    }

    #[test]
    fn only_what_is_overdue_is_under_that_heading() {
        let rows = rows(&[Action::Typed, Action::Unavailable, Action::Unavailable]);
        let sections = |first, overdue| Headings::Agenda(first, overdue).sections(&rows, 0, 0);
        let (late, next) = (|i| (i, "Overdue".to_string()), |i| (i, "To come".into()));
        assert_eq!(sections(0, 0), [next(0)]);
        assert_eq!(sections(1, 0), [next(1)]);
        assert_eq!(sections(1, 1), [late(1), next(2)]);
        assert_eq!(sections(0, 3), [late(0)]);
        assert_eq!(sections(3, 0), []);
    }

    #[test]
    fn rows_with_the_same_action_keep_their_own_selection() {
        let tea = || Action::Countdown("Tea".into());
        let old = rows(&[Action::Unavailable, Action::Unavailable, tea(), tea()]);
        for i in 0..old.len() {
            assert_eq!(same_action(&old, i, &old), Some(i));
        }
        assert_eq!(same_action(&old, 3, &old[..3]), Some(2));
        assert_eq!(same_action(&old, 3, &old[..2]), None);
        assert_eq!(same_action(&[], 0, &old), None);
    }

    #[test]
    fn a_countdown_that_is_gone_passes_the_selection_to_the_nearest_one() {
        let timer = |name: &str| Action::Countdown(name.into());
        let left = rows(&[Action::Quick(0), Action::Quick(1), timer("a"), timer("b")]);
        assert_eq!(nearest_countdown(&left, 4), Some(3));
        assert_eq!(nearest_countdown(&left, 3), Some(3));
        assert_eq!(nearest_countdown(&left, 0), Some(2));
        assert_eq!(nearest_countdown(&left[..2], 2), Some(1));
        assert_eq!(nearest_countdown(&[], 2), None);
    }

    #[test]
    fn shift_return_never_runs_a_program_from_the_previous_query() {
        let file = |program| Action::OpenPath {
            path: "/tmp/tool".into(),
            is_dir: false,
            program,
        };
        assert!(file(true).shift_return(true).is_none());
        assert!(
            matches!(file(true).shift_return(false), Some(Action::RunProgram(path)) if path == "/tmp/tool")
        );
        assert!(matches!(
            file(false).shift_return(false),
            Some(Action::Terminal(_))
        ));
    }

    #[test]
    fn operators_are_dimmed_and_markup_is_escaped() {
        assert_eq!(
            expression_markup("12+12"),
            r#"12<span alpha="55%">+</span>12"#
        );
        assert_eq!(
            expression_markup("5 in to cm"),
            r#"5 in <span alpha="55%">to</span> cm"#
        );
        assert_eq!(expression_markup("1<2 & 3>2"), "1&lt;2 &amp; 3&gt;2");
        assert!(pango::parse_markup(&expression_markup("<b>&(x"), '\0').is_ok());
    }

    /// One test, since GTK stays on the thread that initialised it.
    #[test]
    fn slots_are_reused_and_added_by_the_page() {
        if gtk::init().is_err() {
            eprintln!("skipped: GTK row test needs a display");
            return;
        }
        reusing_a_hidden_calculator_slot_restores_the_line();
        headings_follow_the_groups_without_being_rows();
        scrolling_near_the_end_adds_a_page();
        super::tools::tests::the_buttons_are_for_the_item_under_the_mouse();
        crate::details::styles::tests::an_edited_text_looks_like_a_new_one();
    }

    fn headings_follow_the_groups_without_being_rows() {
        let list = RowList::new();
        let shown = || -> Vec<(usize, String)> {
            let slots = list.slots.borrow();
            let visible = slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.row.get_visible());
            visible
                .filter_map(|(i, s)| {
                    let label = s.row.header().and_downcast::<gtk::Label>()?;
                    Some((i, label.text().into()))
                })
                .collect()
        };
        let app = || Action::Launch("a.desktop".into());
        list.set_headings(Headings::All("Suggestions"));
        list.set(rows(&[app(), app(), app()]), false);
        assert_eq!(shown(), [(0, "Suggestions".into())]);
        list.set_headings(Headings::Results);
        list.set(rows(&[app(), app(), Action::MoreFiles]), false);
        assert_eq!(shown(), [(0, "Results (2)".into()), (2, "Files".into())]);
        assert_eq!((list.len(), list.selected()), (3, Some(0)));
        list.set(rows(&[app(), Action::MoreFiles, Action::MoreFiles]), false);
        assert_eq!(shown(), [(0, "Results (1)".into()), (1, "Files".into())]);
        // Counted later, past the rows listed.
        list.set_counts(4, Some(502));
        list.update_headings();
        assert_eq!(
            shown(),
            [(0, "Results (5)".into()), (1, "Files (502)".into())]
        );
        list.set_counts(0, Some(0));
        // A card has its own heading.
        let mut calculation = rows(&[Action::Nothing, app()]);
        calculation[0].card = Some(Card {
            heading: "Calculator".into(),
            from: "6*7".into(),
            from_label: "Expression".into(),
            to: "42".into(),
            to_label: "Result".into(),
        });
        list.set(calculation, false);
        assert_eq!(shown(), [(1, "Results (1)".into())]);
        list.set_headings(Headings::None);
        list.set(rows(&[app(), app()]), false);
        assert!(shown().is_empty());
    }

    fn scrolling_near_the_end_adds_a_page() {
        let list = RowList::new();
        let row = |i: usize| Row {
            title: i.to_string(),
            subtitle: String::new(),
            icon: Icon::Glyph("x".into()),
            accessory: String::new(),
            action: Action::Nothing,
            card: None,
        };
        let visible = || {
            let slots = list.slots.borrow();
            slots.iter().filter(|s| s.row.get_visible()).count()
        };
        list.set((0..250).map(row).collect(), false);
        assert_eq!(visible(), PAGE);
        let adjustment = list.scroller.vadjustment();
        adjustment.configure(0.0, 0.0, 4000.0, 1.0, 1.0, 500.0);
        assert!(!list.growing.get());
        adjustment.set_value(3400.0);
        assert!(list.growing.get());
        // Called here, not by the main loop, which other tests share.
        list.add_page();
        assert_eq!(visible(), 2 * PAGE);
        assert_eq!(
            list.slots.borrow()[PAGE + 1].title.text(),
            (PAGE + 1).to_string()
        );
        // Rows arriving below keep the pages; a new list starts over.
        list.set((0..300).map(row).collect(), true);
        assert_eq!(visible(), 2 * PAGE);
        list.set((0..300).map(row).collect(), false);
        assert_eq!(visible(), PAGE);
        // A pending scroll must not grow a replacement query.
        adjustment.set_value(3400.0);
        assert!(list.growing.get());
        list.set((0..300).map(row).collect(), false);
        list.add_page();
        assert_eq!(visible(), PAGE);
        assert!(!list.growing.get());
        // Stepping down reaches the last row.
        for _ in 0..299 {
            list.step(1);
        }
        assert_eq!(list.selected(), Some(299));
        assert_eq!(visible(), 300);
        list.set(vec![row(0)], false);
        assert_eq!(visible(), 1);
    }

    fn reusing_a_hidden_calculator_slot_restores_the_line() {
        let list = RowList::new();
        list.scroller.set_visible(false);
        let line = Row {
            title: "Clipboard entry".into(),
            subtitle: String::new(),
            icon: Icon::Name("edit-paste".into()),
            accessory: String::new(),
            action: Action::Clip(1),
            card: None,
        };
        let mut calculation = line.clone();
        calculation.action = Action::Copy {
            main: "42".into(),
            alt: "6*7 = 42".into(),
        };
        calculation.card = Some(Card {
            heading: "Calculator".into(),
            from: "6*7".into(),
            from_label: "Expression".into(),
            to: "42".into(),
            to_label: "Result".into(),
        });
        list.set(vec![calculation], false);
        list.set(vec![line], false);
        list.scroller.set_visible(true);

        let slots = list.slots.borrow();
        let slot = &slots[0];
        assert!(slot.line.get_visible());
        assert!(!slot.card.borrow().as_ref().unwrap().root.get_visible());
        assert!(!slot.row.has_css_class("card"));
    }
}
