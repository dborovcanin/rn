//! The clipboard view's right side: the selected entry whole (text, the
//! files of a file copy, or the picture) above its details, as in vicinae.
//! Pictures are decoded from the 1024 px thumbnail only while shown, and
//! dropped when the selection moves or the window hides.

use gtk4::prelude::*;
use gtk4::{self as gtk, pango};
use rn::clipboard::{self, Entry, Kind, Store};

/// Text shown in the preview at most; the rest is cut.
const TEXT_MAX: usize = 64 << 10;

pub struct Preview {
    pub root: gtk::Box,
    stack: gtk::Stack,
    text: gtk::TextView,
    picture: gtk::Picture,
    details: gtk::Grid,
}

impl Preview {
    pub fn new() -> Self {
        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .build();
        text.add_css_class("preview-text");
        let text_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&text)
            .build();
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::ScaleDown);
        picture.set_can_shrink(true);
        let empty = gtk::Label::new(Some("Nothing copied yet"));
        empty.add_css_class("subtitle");
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(&text_scroll, Some("text"));
        stack.add_named(&picture, Some("image"));
        stack.add_named(&empty, Some("empty"));
        let details = gtk::Grid::builder()
            .column_spacing(16)
            .row_spacing(4)
            .build();
        details.add_css_class("details");
        let hint = gtk::Label::new(Some("↵ Copy    ^P Pin    Del Remove"));
        hint.add_css_class("hint");
        hint.set_xalign(0.0);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("preview");
        root.set_hexpand(true);
        root.append(&stack);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&details);
        root.append(&hint);
        Self {
            root,
            stack,
            text,
            picture,
            details,
        }
    }

    /// Shows `entry`, read from `store`, or the empty state.
    pub fn show(&self, entry: Option<&Entry>, store: Option<&Store>, now: i64) {
        self.clear();
        let (Some(entry), Some(store)) = (entry, store) else {
            self.stack.set_visible_child_name("empty");
            return;
        };
        let mut details: Vec<(&str, String)> = Vec::new();
        match entry.kind {
            Kind::Image => {
                self.picture.set_filename(Some(store.thumbnail(entry)));
                self.stack.set_visible_child_name("image");
                details.push((
                    "Type",
                    format!("Image ({})", entry.mime.trim_start_matches("image/")),
                ));
                if let (Some(w), Some(h)) = (entry.width, entry.height) {
                    details.push(("Dimensions", format!("{w} × {h}")));
                }
            }
            kind => {
                let content = store.content(entry.id).ok().flatten().map(|(_, b)| b);
                let text = String::from_utf8_lossy(content.as_deref().unwrap_or_default());
                let shown = if kind == Kind::File {
                    clipboard::uri_list_paths(&text).join("\n")
                } else {
                    cut(&text, TEXT_MAX)
                };
                self.text.buffer().set_text(&shown);
                self.stack.set_visible_child_name("text");
                let name = match kind {
                    Kind::Link => "Link",
                    Kind::File => "Files",
                    _ => "Text",
                };
                details.push(("Type", name.into()));
                if kind == Kind::File {
                    details.push(("Files", shown.lines().count().to_string()));
                } else {
                    details.push(("Characters", text.chars().count().to_string()));
                    details.push(("Words", text.split_whitespace().count().to_string()));
                    details.push(("Lines", text.lines().count().max(1).to_string()));
                }
            }
        }
        details.push(("Size", clipboard::human_size(entry.size)));
        details.push(("Copied", clipboard::age_long(now - entry.used_at)));
        if entry.uses > 1 {
            details.push(("Times copied", entry.uses.to_string()));
        }
        if entry.created_at != entry.used_at {
            details.push(("First copied", clipboard::age_long(now - entry.created_at)));
        }
        if entry.pinned {
            details.push(("Pinned", "yes".into()));
        }
        for (row, (key, value)) in details.into_iter().enumerate() {
            let key = gtk::Label::new(Some(key));
            key.set_xalign(0.0);
            key.add_css_class("subtitle");
            let value = gtk::Label::new(Some(&value));
            value.set_xalign(0.0);
            value.set_ellipsize(pango::EllipsizeMode::End);
            self.details.attach(&key, 0, row as i32, 1, 1);
            self.details.attach(&value, 1, row as i32, 1, 1);
        }
    }

    /// Drops the shown content: the picture's texture and the text.
    pub fn clear(&self) {
        self.picture.set_paintable(None::<&gtk4::gdk::Paintable>);
        self.text.buffer().set_text("");
        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
    }
}

/// At most `max` bytes of `text`, cut on a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &text[..end])
}
