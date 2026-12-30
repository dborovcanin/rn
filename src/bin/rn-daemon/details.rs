//! The longer text of a planner item, edited in the place of the month. What
//! is written is stored whichever way it closes.

use gtk4::prelude::*;
use gtk4::{self as gtk, pango};
use std::cell::Cell;

pub struct Details {
    pub root: gtk::Box,
    title: gtk::Label,
    when: gtk::Label,
    text: gtk::TextView,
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
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&text)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("item-details");
        root.set_visible(false);
        root.append(&title);
        root.append(&when);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&scroller);
        Self {
            root,
            title,
            when,
            text,
            item: Cell::new(None),
        }
    }

    /// Shows `text`, of item `id`, with the cursor after it.
    pub fn open(&self, id: i64, title: &str, when: &str, text: &str) {
        self.item.set(Some(id));
        self.title.set_text(title);
        self.when.set_text(when);
        self.set_text(text);
        self.root.set_visible(true);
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

    /// Hides it: the item that was shown, and its text now.
    pub fn close(&self) -> Option<(i64, String)> {
        let id = self.item.take()?;
        let text = self.text();
        self.root.set_visible(false);
        self.set_text("");
        Some((id, text))
    }
}
