//! An `output` script's view: its stdout as monospace text, kept scrolled
//! to the end while lines arrive.

use gtk4::prelude::*;
use gtk4::{self as gtk};

pub struct Output {
    pub root: gtk::ScrolledWindow,
    view: gtk::TextView,
    /// Stays at the end of the text as it grows.
    end: gtk::TextMark,
}

impl Output {
    pub fn new() -> Self {
        let view = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(10)
            .right_margin(10)
            .top_margin(4)
            .build();
        view.add_css_class("preview-text");
        let buffer = view.buffer();
        let end = buffer.create_mark(None, &buffer.end_iter(), false);
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&view)
            .build();
        root.set_visible(false);
        Self { root, view, end }
    }

    pub fn clear(&self) {
        self.view.buffer().set_text("");
    }

    /// Adds `lines` at the end and scrolls to them.
    pub fn append(&self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let buffer = self.view.buffer();
        let mut text = String::new();
        if buffer.char_count() > 0 {
            text.push('\n');
        }
        text.push_str(&lines.join("\n"));
        buffer.insert(&mut buffer.end_iter(), &text);
        self.view.scroll_mark_onscreen(&self.end);
    }

    pub fn has_selection(&self) -> bool {
        self.view.buffer().has_selection()
    }

    pub fn text(&self) -> String {
        let buffer = self.view.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .into()
    }
}
