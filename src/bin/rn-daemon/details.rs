//! The longer text of a planner item, edited in the place of the month. It is
//! Markdown, which looks like what it says while it is typed. What is written
//! is stored whichever way it closes.

use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib, pango};
use rn::markdown::edit::{self, Edit};
use rn::markdown::source::{self, Look};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy)]
enum Format {
    /// Around the selection, or the cursor.
    Style(&'static str),
    Task,
}

/// Its button's markup and tooltip, and its key with Ctrl, and with Shift.
type Button = (Format, &'static str, &'static str, gdk::Key, bool);

const BUTTONS: [Button; 5] = {
    use Format::*;
    [
        (Style("**"), "<b>B</b>", "Bold (Ctrl+B)", gdk::Key::b, false),
        (
            Style("*"),
            "<i>I</i>",
            "Italic (Ctrl+I)",
            gdk::Key::i,
            false,
        ),
        (
            Style("~~"),
            "<s>S</s>",
            "Strikethrough (Ctrl+Shift+X)",
            gdk::Key::x,
            true,
        ),
        (Style("`"), "&lt;&gt;", "Code (Ctrl+E)", gdk::Key::e, false),
        (
            Task,
            "☑",
            "Task, ticked off or not (Ctrl+T)",
            gdk::Key::t,
            false,
        ),
    ]
};

/// Later ones win where they overlap.
const LOOKS: [Look; 11] = [
    Look::Quote,
    Look::Title,
    Look::Heading,
    Look::Subheading,
    Look::Bold,
    Look::Italic,
    Look::Code,
    Look::Strike,
    Look::Done,
    Look::Marker,
    Look::Edge,
];
/// The tag of an edge that is out of sight: too small to take any room. What
/// GTK calls invisible it leaves out of the line, and then puts a click on the
/// next letter inside of it.
const HIDDEN: &str = "Hidden";

pub struct Details {
    pub root: gtk::Box,
    title: gtk::Label,
    when: gtk::Label,
    text: gtk::TextView,
    edges: Rc<Edges>,
    /// The item shown.
    item: Cell<Option<i64>>,
}

impl Details {
    pub fn new() -> Self {
        let label = |class: &str| {
            let label = gtk::Label::new(None);
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_single_line_mode(true);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            label
        };
        let (title, when) = (label("item-title"), label("item-when"));
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .build();
        for look in LOOKS {
            text.buffer().tag_table().add(&tag(look));
        }
        let hidden = gtk::TextTag::builder().name(HIDDEN).scale(0.001).build();
        hidden.set_foreground_rgba(Some(&gdk::RGBA::TRANSPARENT));
        text.buffer().tag_table().add(&hidden);
        let edges = Rc::new(Edges::default());
        let styled = edges.clone();
        text.buffer()
            .connect_changed(move |buffer| style(buffer, &styled));
        let near = edges.clone();
        text.buffer().connect_cursor_position_notify(move |buffer| {
            if !near.held.get() {
                near.show(buffer);
            }
        });
        text.add_controller(ticks(&text));
        text.add_controller(holds(&text, &edges));
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&text)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("item-details");
        root.set_visible(false);
        root.append(&title);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        line.append(&when);
        for (format, markup, tooltip, ..) in BUTTONS {
            let label = gtk::Label::new(None);
            label.set_markup(markup);
            let button = gtk::Button::builder().child(&label).build();
            button.set_tooltip_text(Some(tooltip));
            // The text keeps the keyboard.
            button.set_focusable(false);
            let text = text.clone();
            button.connect_clicked(move |_| apply(&text, format));
            line.append(&button);
        }
        root.append(&line);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&scroller);
        Self {
            root,
            title,
            when,
            text,
            edges,
            item: Cell::new(None),
        }
    }

    /// Shows `text`, of item `id`, with the cursor after it.
    pub fn open(&self, id: i64, title: &str, when: &str, text: &str) {
        self.item.set(Some(id));
        self.title.set_text(title);
        self.when.set_text(when);
        self.root.set_visible(true);
        let mut faint = self.text.color();
        faint.set_alpha(0.45);
        for look in [Look::Marker, Look::Edge, Look::Done] {
            let tag = self.text.buffer().tag_table().lookup(&format!("{look:?}"));
            tag.expect("a tag").set_foreground_rgba(Some(&faint));
        }
        self.set_text(text);
        self.text.grab_focus();
    }

    /// Undoing stops here.
    pub fn set_text(&self, text: &str) {
        let buffer = self.text.buffer();
        buffer.begin_irreversible_action();
        buffer.set_text(text);
        buffer.end_irreversible_action();
        buffer.place_cursor(&buffer.end_iter());
    }

    pub fn text(&self) -> String {
        let buffer = self.text.buffer();
        let (start, end) = buffer.bounds();
        buffer.text(&start, &end, false).trim_end().into()
    }

    pub fn is_open(&self) -> bool {
        self.item.get().is_some()
    }

    pub fn has_keys(&self) -> bool {
        self.is_open() && self.text.is_focus()
    }

    /// A key that edits more than a letter; `false` leaves it to the text.
    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        self.edges.release(&self.text.buffer());
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if state.contains(gdk::ModifierType::CONTROL_MASK) {
            let key = key.to_lower();
            let button = BUTTONS.iter().find(|b| (b.3, b.4) == (key, shift));
            button.inspect(|b| apply(&self.text, b.0)).is_some()
        } else {
            let (text, selected) = selection(&self.text);
            let edit = match key {
                gdk::Key::Return | gdk::Key::KP_Enter if selected.is_empty() => {
                    edit::new_line(&text, selected.start)
                }
                gdk::Key::Tab => edit::indent(&text, selected, false),
                gdk::Key::ISO_Left_Tab => edit::indent(&text, selected, true),
                _ => return false,
            };
            let edited = edit.map(|edit| change(&self.text, &text, edit)).is_some();
            // Shift+Tab would leave the text.
            edited || key == gdk::Key::ISO_Left_Tab
        }
    }

    /// Hides it: the item that was shown, and its text now.
    pub fn close(&self) -> Option<(i64, String)> {
        let id = self.item.take()?;
        let text = self.text();
        self.root.set_visible(false);
        self.set_text("");
        Some((id, text))
    }
}

fn tag(look: Look) -> gtk::TextTag {
    let tag = gtk::TextTag::new(Some(&format!("{look:?}")));
    let large = |scale| {
        tag.set_scale(scale);
        tag.set_weight(700);
    };
    match look {
        Look::Title => large(1.35),
        Look::Heading => large(1.15),
        Look::Subheading => large(1.0),
        Look::Bold => tag.set_weight(700),
        Look::Italic | Look::Quote => tag.set_style(pango::Style::Italic),
        Look::Strike | Look::Done => tag.set_strikethrough(true),
        Look::Code => {
            tag.set_family(Some("monospace"));
            tag.set_background_rgba(Some(&gdk::RGBA::new(0.5, 0.5, 0.5, 0.2)));
        }
        Look::Marker | Look::Edge => tag.set_strikethrough(false),
    }
    tag
}

/// Markup around a part of a line, and all it belongs to, in characters.
struct Edge {
    at: Range<i32>,
    whole: Range<i32>,
    hidden: bool,
}

/// The edges of bold, italic, struck out text and code, hidden unless the
/// cursor or the selection touches that text.
#[derive(Default)]
struct Edges {
    all: RefCell<Vec<Edge>>,
    /// While the mouse selects, nothing may move under it.
    held: Cell<bool>,
    presses: Cell<u32>,
}

impl Edges {
    fn show(&self, buffer: &gtk::TextBuffer) {
        let cursor = buffer.cursor_position();
        let selected = buffer.selection_bounds();
        let (from, to) =
            selected.map_or((cursor, cursor), |(from, to)| (from.offset(), to.offset()));
        for edge in self.all.borrow_mut().iter_mut() {
            let hide = edge.whole.end < from || to < edge.whole.start;
            if hide == edge.hidden {
                continue;
            }
            edge.hidden = hide;
            let start = buffer.iter_at_offset(edge.at.start);
            let end = buffer.iter_at_offset(edge.at.end);
            match hide {
                true => buffer.apply_tag_by_name(HIDDEN, &start, &end),
                false => buffer.remove_tag_by_name(HIDDEN, &start, &end),
            }
        }
    }

    /// The mouse is done.
    fn release(&self, buffer: &gtk::TextBuffer) {
        if self.held.replace(false) {
            self.show(buffer);
        }
    }
}

/// Holds the edges from a press of the mouse until no second one can follow:
/// it has to find the word where the first one did.
fn holds(view: &gtk::TextView, edges: &Rc<Edges>) -> gtk::EventControllerLegacy {
    let events = gtk::EventControllerLegacy::new();
    events.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (buffer, edges) = (view.buffer(), edges.clone());
    let wait = view.settings().gtk_double_click_time().max(0) as u64;
    events.connect_event(move |_, event| {
        match event.event_type() {
            gdk::EventType::ButtonPress => {
                edges.held.set(true);
                edges.presses.set(edges.presses.get() + 1);
            }
            gdk::EventType::ButtonRelease => {
                let (buffer, edges, press) = (buffer.clone(), edges.clone(), edges.presses.get());
                glib::timeout_add_local_once(Duration::from_millis(wait), move || {
                    if edges.presses.get() == press {
                        edges.release(&buffer);
                    }
                });
            }
            _ => {}
        }
        glib::Propagation::Proceed
    });
    events
}

/// Has every part of the text look like what it says.
fn style(buffer: &gtk::TextBuffer, edges: &Edges) {
    let (start, end) = buffer.bounds();
    buffer.remove_all_tags(&start, &end);
    let text = buffer.text(&start, &end, true);
    let looks = source::looks(&text);
    edges.all.borrow_mut().clear();
    if looks.is_empty() {
        return;
    }
    // GTK counts characters.
    let mut at = vec![0; text.len() + 1];
    let mut count = 0;
    for (byte, _) in text.char_indices() {
        at[byte] = count;
        count += 1;
    }
    at[text.len()] = count;
    for (range, look) in &looks {
        let iter = |byte: usize| buffer.iter_at_offset(at[byte]);
        buffer.apply_tag_by_name(&format!("{look:?}"), &iter(range.start), &iter(range.end));
    }
    let chars = |range: Range<usize>| at[range.start]..at[range.end];
    let all = source::edges(&looks).into_iter().map(|(at, whole)| Edge {
        at: chars(at),
        whole: chars(whole),
        hidden: false,
    });
    edges.all.replace(all.collect());
    edges.show(buffer);
}

/// The text, and what of it is selected or where the cursor is, in bytes.
fn selection(view: &gtk::TextView) -> (String, Range<usize>) {
    let buffer = view.buffer();
    let (start, end) = buffer.bounds();
    let bytes = |to: &gtk::TextIter| buffer.text(&start, to, true).len();
    let selected = match buffer.selection_bounds() {
        Some((from, to)) => bytes(&from)..bytes(&to),
        None => {
            let cursor = bytes(&buffer.iter_at_offset(buffer.cursor_position()));
            cursor..cursor
        }
    };
    (buffer.text(&start, &end, true).into(), selected)
}

fn apply(view: &gtk::TextView, format: Format) {
    let (text, selected) = selection(view);
    let edit = match format {
        Format::Style(marker) => edit::toggle_style(&text, selected, marker),
        Format::Task => edit::toggle_task(&text, selected),
    };
    change(view, &text, edit);
}

/// Makes `edit` to `text`, the view's, as one step to undo.
fn change(view: &gtk::TextView, text: &str, edit: Edit) {
    let buffer = view.buffer();
    let iter = |text: &str, byte: usize| {
        let chars = text[..byte].chars().count();
        buffer.iter_at_offset(chars as i32)
    };
    buffer.begin_user_action();
    let mut from = iter(text, edit.range.start);
    buffer.delete(&mut from, &mut iter(text, edit.range.end));
    buffer.insert(&mut from, &edit.insert);
    buffer.end_user_action();
    let mut text = text.to_string();
    text.replace_range(edit.range, &edit.insert);
    let (from, to) = (iter(&text, edit.select.start), iter(&text, edit.select.end));
    buffer.select_range(&to, &from);
    view.scroll_mark_onscreen(&buffer.get_insert());
}

/// Ctrl+click on a task's checkbox ticks it off, or not again.
fn ticks(view: &gtk::TextView) -> gtk::GestureClick {
    let click = gtk::GestureClick::new();
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let view = view.downgrade();
    click.connect_pressed(move |click, _, x, y| {
        let state = click.current_event_state();
        let Some(view) = view.upgrade() else { return };
        let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let Some(iter) = view.iter_at_location(x, y) else {
            return;
        };
        let (text, _) = selection(&view);
        let at = view
            .buffer()
            .text(&view.buffer().start_iter(), &iter, true)
            .len();
        if state.contains(gdk::ModifierType::CONTROL_MASK) && edit::is_checkbox(&text, at) {
            click.set_state(gtk::EventSequenceState::Claimed);
            change(&view, &text, edit::toggle_task(&text, at..at));
        }
    });
    click
}
