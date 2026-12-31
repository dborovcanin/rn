//! Finds in the text of the details: a field above it, how many places have
//! what is typed there, and keys and buttons that go from one to the next.

use super::text::{Found, Text};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk};
use std::cell::Cell;
use std::rc::Rc;

pub struct Find {
    pub root: gtk::Box,
    field: gtk::Text,
    count: gtk::Label,
    buttons: [gtk::Button; 2],
    view: Text,
    /// Where the place to show is looked for from on, in characters: the one
    /// shown last, or where the cursor was put since.
    from: Cell<i32>,
    /// What the text is scrolled to.
    shown: gtk::TextMark,
}

impl Find {
    pub fn new(view: &Text) -> Rc<Self> {
        let field = gtk::Text::new();
        field.set_placeholder_text(Some("Find (Ctrl+F)"));
        field.add_css_class("item-find");
        // In a narrow window it leaves room for the date.
        field.set_width_chars(4);
        field.set_max_width_chars(16);
        let count = gtk::Label::new(None);
        count.add_css_class("item-found");
        let previous = ("↑", "Previous (Shift+Return)");
        let buttons = [previous, ("↓", "Next (Return)")].map(|(label, tooltip)| {
            let button = gtk::Button::with_label(label);
            button.set_tooltip_text(Some(tooltip));
            // The field, or the text, keeps the keyboard.
            button.set_focusable(false);
            button.set_visible(false);
            button
        });
        // The field last, which then stays where it is.
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        root.set_margin_end(8);
        root.append(&count);
        buttons.iter().for_each(|button| root.append(button));
        root.append(&field);
        let buffer = view.buffer();
        let this = Rc::new(Self {
            root,
            field,
            count,
            buttons,
            view: view.clone(),
            from: Cell::new(0),
            shown: buffer.create_mark(None, &buffer.start_iter(), true),
        });
        this.follow(&buffer);
        this
    }

    fn follow(self: &Rc<Self>, buffer: &gtk::TextBuffer) {
        for (button, by) in self.buttons.iter().zip([-1, 1]) {
            let me = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = me.upgrade() {
                    this.go(by);
                }
            });
        }
        let me = Rc::downgrade(self);
        self.field.connect_changed(move |_| {
            if let Some(this) = me.upgrade() {
                this.find();
                this.show();
            }
        });
        let me = Rc::downgrade(self);
        buffer.connect_cursor_position_notify(move |buffer| {
            if let Some(this) = me.upgrade() {
                this.from.set(buffer.cursor_position());
            }
        });
        let me = Rc::downgrade(self);
        buffer.connect_changed(move |buffer| {
            let this = me.upgrade().filter(|this| !this.query().is_empty());
            if let Some(this) = this {
                this.from.set(buffer.cursor_position());
                this.find();
            }
        });
    }

    fn query(&self) -> String {
        self.field.text().into()
    }

    pub fn set_query(&self, query: &str) {
        self.field.set_text(query);
    }

    pub fn has_keys(&self) -> bool {
        self.field.is_focus()
    }

    pub fn open(&self) -> bool {
        self.field.grab_focus()
    }

    /// Back to the text, where the place shown is selected.
    pub fn close(&self) {
        let shown = self.view.found().current();
        if let Some(shown) = shown {
            let buffer = self.view.buffer();
            let iter = |at| buffer.iter_at_offset(at);
            buffer.select_range(&iter(shown.start), &iter(shown.end));
        }
        self.set_query("");
        self.view.grab_focus();
    }

    /// `2/17`, once there is something to find.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn told(&self) -> String {
        self.count.text().into()
    }

    /// A key in the field; `false` leaves it to that.
    pub fn key(&self, key: gdk::Key, shift: bool) -> bool {
        use gdk::Key;
        match key {
            Key::Return | Key::KP_Enter if shift => self.go(-1),
            Key::Return | Key::KP_Enter | Key::Down => self.go(1),
            Key::Up => self.go(-1),
            Key::Tab | Key::ISO_Left_Tab => return self.view.grab_focus(),
            _ => return false,
        }
        true
    }

    /// Shows the next place, or with -1 the one before.
    fn go(&self, by: isize) {
        if let Some(shown) = self.view.go(by) {
            self.from.set(shown.start);
            self.tell();
            self.show();
        }
    }

    fn find(&self) {
        let (buffer, query) = (self.view.buffer(), self.query());
        let mut at = Vec::new();
        if !query.is_empty() {
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
            let found = rn::find::occurrences(&text, &query).into_iter();
            at = found.map(|r| r.start as i32..r.end as i32).collect();
        }
        let next = at.partition_point(|r| r.start < self.from.get());
        let shown = if next < at.len() { next } else { 0 };
        self.view.set_found(Found { at, shown });
        self.tell();
    }

    /// Which place is shown, of how many.
    fn tell(&self) {
        let (shown, count) = (self.view.found().shown, self.view.found().at.len());
        self.count.set_text(&match count {
            0 if self.query().trim().is_empty() => String::new(),
            0 => "0/0".into(),
            _ => format!("{}/{count}", shown + 1),
        });
        for button in &self.buttons {
            button.set_visible(count > 0);
        }
    }

    /// Scrolls to the place shown.
    fn show(&self) {
        let shown = self.view.found().current();
        if let Some(shown) = shown {
            let buffer = self.view.buffer();
            buffer.move_mark(&self.shown, &buffer.iter_at_offset(shown.start));
            // Unlike `scroll_to_iter` it waits for lines not measured yet.
            let margin = 0.15;
            self.view
                .scroll_to_mark(&self.shown, margin, false, 0.0, 0.0);
        }
    }
}
