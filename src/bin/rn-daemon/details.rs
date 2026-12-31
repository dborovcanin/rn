//! A planner item, edited in the place of the month and the list: when it is,
//! and its text. The first line of that is the title, the rest Markdown, which
//! looks like what it says while it is typed. What is written is stored
//! whichever way it closes.

use chrono::NaiveDate;
use find::Find;
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib};
use rn::markdown::edit::{self, Edit};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use text::Text;

mod find;
pub mod styles;
mod text;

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

/// What was opened.
struct Opened {
    /// `None` for a new item.
    id: Option<i64>,
    /// The day it was opened on.
    day: NaiveDate,
    when: String,
}

/// An item as it was left.
pub struct Edited {
    pub id: Option<i64>,
    pub day: NaiveDate,
    /// When it is, if that was changed.
    pub when: Option<String>,
    pub title: String,
    pub details: String,
}

pub struct Details {
    pub root: gtk::Box,
    when: gtk::Text,
    find: Rc<Find>,
    text: Text,
    opened: RefCell<Option<Opened>>,
}

impl Details {
    /// `changed` is told of every other time and day typed, `open` of the
    /// address of a link to open.
    pub fn new(changed: impl Fn(&str) + 'static, open: impl Fn(&str) + 'static) -> Self {
        let when = gtk::Text::new();
        when.add_css_class("item-when");
        when.set_hexpand(true);
        when.set_propagate_text_width(true);
        when.set_tooltip_text(Some("Day, time and repeat (Ctrl+D)"));
        when.connect_changed(move |when| changed(&when.text()));
        let text = Text::new();
        text.add_controller(clicks(&text, open));
        point(&text);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .child(&text)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("item-details");
        root.set_visible(false);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        // As far from the rule below as from the one above.
        line.set_margin_bottom(4);
        line.append(&when);
        let find = Find::new(&text);
        line.append(&find.root);
        for (format, markup, tooltip, ..) in BUTTONS {
            let label = gtk::Label::new(None);
            label.set_markup(markup);
            let button = gtk::Button::builder().child(&label).build();
            button.set_tooltip_text(Some(tooltip));
            // The text keeps the keyboard.
            button.set_focusable(false);
            let text = text.clone();
            button.connect_clicked(move |_| apply(text.upcast_ref(), format));
            line.append(&button);
        }
        root.append(&line);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&scroller);
        Self {
            root,
            when,
            find,
            text,
            opened: RefCell::new(None),
        }
    }

    /// Shows the `text` of item `id`, or of a new one, with the cursor after it.
    pub fn open(&self, id: Option<i64>, day: NaiveDate, when: &str, text: &str) {
        let when = when.to_string();
        self.when.set_text(&when);
        self.opened.replace(Some(Opened { id, day, when }));
        self.root.set_visible(true);
        let accent = self.when.color();
        self.text
            .styles()
            .match_text(self.text.upcast_ref(), accent);
        self.set_text(text);
        self.text.grab_focus();
    }

    /// As if typed where the cursor is.
    pub fn type_text(&self, text: &str) {
        if self.finds() {
            self.find.set_query(text);
        } else if self.when.is_focus() {
            self.when.set_text(text);
        } else {
            self.set_text(text);
        }
    }

    /// Whether what is typed is to be found in the text.
    pub fn finds(&self) -> bool {
        self.find.has_keys()
    }

    /// Which of the places found is shown, and how many there are.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn found(&self) -> String {
        self.find.told()
    }

    /// Back from finding to the text; `false` when it is not found in.
    pub fn end_find(&self) -> bool {
        let finds = self.finds();
        if finds {
            self.find.close();
        }
        finds
    }

    pub fn when(&self) -> String {
        self.when.text().into()
    }

    /// Undoing stops here.
    fn set_text(&self, text: &str) {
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
        self.opened.borrow().is_some()
    }

    pub fn has_keys(&self) -> bool {
        self.is_open() && (self.text.is_focus() || self.when.is_focus() || self.finds())
    }

    /// A key that edits more than a letter; `false` leaves it to the text.
    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        self.text.styles().release(&self.text.buffer());
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let to_when = ctrl && !shift && key.to_lower() == gdk::Key::d;
        if ctrl && !shift && key.to_lower() == gdk::Key::f {
            return self.find.open();
        }
        if self.finds() && !to_when {
            return self.find.key(key, shift);
        }
        if self.when.is_focus() {
            use gdk::Key;
            let back = to_when
                || matches!(
                    key,
                    Key::Return | Key::KP_Enter | Key::Tab | Key::ISO_Left_Tab | Key::Down
                );
            return back && self.text.grab_focus();
        }
        let buffer = self.text.buffer();
        let at_start = buffer.cursor_position() == 0 && !buffer.has_selection();
        if to_when || key == gdk::Key::Up && at_start && state.is_empty() {
            return self.when.grab_focus();
        }
        if ctrl {
            let key = key.to_lower();
            let button = BUTTONS.iter().find(|b| (b.3, b.4) == (key, shift));
            button
                .inspect(|b| apply(self.text.upcast_ref(), b.0))
                .is_some()
        } else {
            use gdk::Key;
            if !matches!(
                key,
                Key::Return | Key::KP_Enter | Key::Tab | Key::ISO_Left_Tab
            ) {
                return false;
            }
            let (text, selected) = selection(self.text.upcast_ref());
            if in_title(&text, &selected) {
                let tab = matches!(key, Key::Tab | Key::ISO_Left_Tab);
                if let Some(body) = buffer.iter_at_line(1).filter(|_| tab) {
                    buffer.place_cursor(&body);
                }
                return tab;
            }
            let edit = match key {
                gdk::Key::Return | gdk::Key::KP_Enter if selected.is_empty() => {
                    edit::new_line(&text, selected.start)
                }
                gdk::Key::Tab => edit::indent(&text, selected, false),
                gdk::Key::ISO_Left_Tab => edit::indent(&text, selected, true),
                _ => return false,
            };
            let edited = edit
                .map(|edit| change(self.text.upcast_ref(), &text, edit))
                .is_some();
            // Shift+Tab would leave the text.
            edited || key == gdk::Key::ISO_Left_Tab
        }
    }

    /// Hides it: the item that was shown, as it is now.
    pub fn close(&self) -> Option<Edited> {
        let opened = self.opened.take()?;
        let (text, when) = (self.text(), self.when());
        self.root.set_visible(false);
        self.find.set_query("");
        self.set_text("");
        let text = text.trim_start_matches(['\n', ' ']);
        let (title, details) = text.split_once('\n').unwrap_or((text, ""));
        Some(Edited {
            id: opened.id,
            day: opened.day,
            title: title.trim().into(),
            details: details.into(),
            when: (when != opened.when).then_some(when),
        })
    }
}

/// Whether some of what is `selected` is in the first line.
fn in_title(text: &str, selected: &Range<usize>) -> bool {
    selected.start <= text.find('\n').unwrap_or(text.len())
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
    if in_title(&text, &selected) {
        return;
    }
    let edit = match format {
        Format::Style(marker) => edit::toggle_style(&text, selected, marker),
        Format::Task => edit::toggle_task(&text, selected),
    };
    change(view, &text, edit);
}

/// Makes `edit` to `text`, the view's, as one step to undo.
fn change(view: &gtk::TextView, text: &str, edit: Edit) {
    let buffer = view.buffer();
    let edit = edit.shortened(text);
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

/// What of `view` is there, in the coordinates of a widget.
enum Spot {
    /// Where the letter is that ticks it off.
    Checkbox(i32),
    Letter(gtk::TextIter),
}

fn spot(view: &Text, x: f64, y: f64) -> Option<Spot> {
    /// Around a checkbox.
    const NEAR: f32 = 3.0;
    let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
    let mouse = gtk::graphene::Point::new(x as f32, y as f32);
    let mut checkboxes = view.styles().checkboxes(view.upcast_ref()).into_iter();
    let checkbox = checkboxes.find(|c| c.place.inset_r(-NEAR, -NEAR).contains_point(&mouse));
    match checkbox {
        Some(checkbox) => Some(Spot::Checkbox(checkbox.at)),
        None => view.iter_at_location(x, y).map(Spot::Letter),
    }
}

/// A click on a task's checkbox ticks it off, or not again. So does Ctrl+click
/// on its markup; on a link it opens that.
fn clicks(view: &Text, open: impl Fn(&str) + 'static) -> gtk::GestureClick {
    let click = gtk::GestureClick::new();
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let view = view.downgrade();
    click.connect_pressed(move |click, _, x, y| {
        let Some(view) = view.upgrade() else { return };
        let (buffer, state) = (view.buffer(), click.current_event_state());
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        match spot(&view, x, y) {
            Some(Spot::Checkbox(at)) => {
                click.set_state(gtk::EventSequenceState::Claimed);
                // The cursor stays where it is, and the text as it is scrolled.
                let (mut from, mut to) = (buffer.iter_at_offset(at), buffer.iter_at_offset(at + 1));
                let tick = if from.char() == ' ' { "x" } else { " " };
                buffer.begin_user_action();
                buffer.delete(&mut from, &mut to);
                buffer.insert(&mut from, tick);
                buffer.end_user_action();
            }
            Some(Spot::Letter(iter)) if ctrl => {
                if let Some(address) = view.styles().link_at(&buffer, &iter) {
                    click.set_state(gtk::EventSequenceState::Claimed);
                    return open(&address);
                }
                let (text, _) = selection(view.upcast_ref());
                let at = buffer.text(&buffer.start_iter(), &iter, true).len();
                if edit::is_checkbox(&text, at) {
                    click.set_state(gtk::EventSequenceState::Claimed);
                    let edit = edit::toggle_task(&text, at..at);
                    change(view.upcast_ref(), &text, edit);
                }
            }
            _ => {}
        }
    });
    click
}

/// The mouse is a hand where a click does something: over a checkbox, and with
/// Ctrl over a link. Without it a link tells what it opens.
fn point(view: &Text) {
    let mouse: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
    let show = {
        let (view, mouse) = (view.downgrade(), mouse.clone());
        move |ctrl: bool| {
            let (Some(view), Some((x, y))) = (view.upgrade(), mouse.get()) else {
                return;
            };
            let hand = match spot(&view, x, y) {
                Some(Spot::Checkbox(_)) => true,
                Some(Spot::Letter(iter)) => ctrl && styles::is_link(&iter),
                None => false,
            };
            let name = if hand { "pointer" } else { "text" };
            if view.cursor().and_then(|cursor| cursor.name()).as_deref() != Some(name) {
                view.set_cursor_from_name(Some(name));
            }
        }
    };
    let motion = gtk::EventControllerMotion::new();
    let (at, moved) = (mouse.clone(), show.clone());
    motion.connect_motion(move |motion, x, y| {
        at.set(Some((x, y)));
        let state = motion.current_event_state();
        moved(state.contains(gdk::ModifierType::CONTROL_MASK));
    });
    motion.connect_leave(move |_| mouse.set(None));
    view.add_controller(motion);

    let keys = gtk::EventControllerKey::new();
    let is_ctrl = |key| matches!(key, gdk::Key::Control_L | gdk::Key::Control_R);
    let pressed = show.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if is_ctrl(key) {
            pressed(true);
        }
        glib::Propagation::Proceed
    });
    keys.connect_key_released(move |_, key, _, _| {
        if is_ctrl(key) {
            show(false);
        }
    });
    view.add_controller(keys);

    view.set_has_tooltip(true);
    view.connect_query_tooltip(|view, x, y, _, tooltip| {
        let Some(Spot::Letter(iter)) = spot(view, x.into(), y.into()) else {
            return false;
        };
        let address = view.styles().link_at(&view.buffer(), &iter);
        let text = address.map(|address| format!("{address}\nCtrl+click to open"));
        tooltip.set_text(text.as_deref());
        text.is_some()
    });
}
