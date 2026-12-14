//! The clipboard view's right side: the selected entry whole (text, the
//! files of a file copy, or the picture) above its details, as in vicinae.
//! Pictures are decoded from the 1024 px thumbnail only while shown, and
//! dropped when the preview changes or the window hides.

use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib, pango};
use rn::clipboard::{self, Entry, Kind, Store};
use rn::rank::Ranker;
use rn::theme::Color;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Text shown in the preview at most; the rest is cut.
const TEXT_MAX: usize = 64 << 10;

enum Body {
    Image(Option<image::RgbaImage>),
    Text(String),
}

struct Content {
    body: Body,
    details: Vec<(&'static str, String)>,
}

pub struct Preview {
    pub root: gtk::Box,
    stack: gtk::Stack,
    text: gtk::TextView,
    match_tag: gtk::TextTag,
    ranker: Rc<RefCell<Ranker>>,
    picture: gtk::Picture,
    details: gtk::Grid,
    generation: Cell<u64>,
    pending: RefCell<Option<(u64, Entry, String)>>,
    loading: Cell<bool>,
}

impl Preview {
    pub fn new(ranker: Rc<RefCell<Ranker>>, match_color: Color) -> Rc<Self> {
        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .build();
        text.add_css_class("preview-text");
        let match_tag = gtk::TextTag::builder()
            .foreground(match_color.hex())
            .build();
        text.buffer().tag_table().add(&match_tag);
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
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("preview");
        root.set_hexpand(true);
        root.append(&stack);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&details);
        Rc::new(Self {
            root,
            stack,
            text,
            match_tag,
            ranker,
            picture,
            details,
            generation: Cell::new(0),
            pending: RefCell::default(),
            loading: Cell::new(false),
        })
    }

    pub fn set_match_color(&self, color: Color) {
        self.match_tag.set_foreground(Some(&color.hex()));
    }

    pub fn request(self: &Rc<Self>, entry: Option<Entry>, query: &str) {
        self.invalidate();
        let Some(entry) = entry else {
            self.show(None, "");
            return;
        };
        self.pending
            .replace(Some((self.generation.get(), entry, query.to_owned())));
        self.load_pending();
    }

    fn load_pending(self: &Rc<Self>) {
        if self.loading.get() {
            return;
        }
        let Some((generation, entry, query)) = self.pending.borrow_mut().take() else {
            return;
        };
        self.loading.set(true);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let content = gio::spawn_blocking(move || read(&entry))
                .await
                .ok()
                .flatten();
            if let Some(this) = weak.upgrade() {
                this.loading.set(false);
                if this.generation.get() == generation {
                    this.show(content, &query);
                }
                this.load_pending();
            }
        });
    }

    fn show(&self, content: Option<Content>, query: &str) {
        self.clear_widgets();
        let Some(Content { body, details }) = content else {
            self.stack.set_visible_child_name("empty");
            return;
        };
        match body {
            Body::Image(image) => {
                if let Some(image) = image {
                    let (width, height) = image.dimensions();
                    let bytes = glib::Bytes::from_owned(image.into_raw());
                    let texture = gdk::MemoryTexture::new(
                        width as i32,
                        height as i32,
                        gdk::MemoryFormat::R8g8b8a8,
                        &bytes,
                        width as usize * 4,
                    );
                    self.picture.set_paintable(Some(&texture));
                }
                self.stack.set_visible_child_name("image");
            }
            Body::Text(text) => {
                let buffer = self.text.buffer();
                buffer.set_text(&text);
                let mut end = buffer.start_iter();
                let mut byte = 0;
                for range in self.ranker.borrow_mut().match_ranges(&text, query) {
                    end.forward_chars(text[byte..range.start].chars().count() as i32);
                    let start = end;
                    end.forward_chars(text[range.clone()].chars().count() as i32);
                    buffer.apply_tag(&self.match_tag, &start, &end);
                    byte = range.end;
                }
                self.stack.set_visible_child_name("text");
            }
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
        self.invalidate();
        self.show(None, "");
    }

    fn invalidate(&self) {
        self.generation.set(self.generation.get() + 1);
        self.pending.borrow_mut().take();
    }

    fn clear_widgets(&self) {
        self.picture.set_paintable(None::<&gtk4::gdk::Paintable>);
        self.text.buffer().set_text("");
        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
    }
}

fn read(entry: &Entry) -> Option<Content> {
    let store = Store::open_read_only(&rn::dirs::data())?;
    let mut details = Vec::new();
    let body = match entry.kind {
        Kind::Image => {
            let image = image::open(store.thumbnail(entry))
                .ok()
                .map(|i| i.into_rgba8());
            details.push((
                "Type",
                format!("Image ({})", entry.mime.trim_start_matches("image/")),
            ));
            if let (Some(w), Some(h)) = (entry.width, entry.height) {
                details.push(("Dimensions", format!("{w} × {h}")));
            }
            Body::Image(image)
        }
        kind => {
            let (current, bytes) = store.content(entry.id).ok().flatten()?;
            if current.hash != entry.hash {
                return None;
            }
            let text = String::from_utf8_lossy(&bytes);
            let name = match kind {
                Kind::Link => "Link",
                Kind::File => "Files",
                _ => "Text",
            };
            details.push(("Type", name.into()));
            if kind == Kind::File {
                let paths = clipboard::uri_list_paths(&text);
                details.push(("Files", paths.len().to_string()));
                Body::Text(cut(&paths.join("\n"), TEXT_MAX))
            } else {
                details.push(("Characters", text.chars().count().to_string()));
                details.push(("Words", text.split_whitespace().count().to_string()));
                details.push(("Lines", text.lines().count().max(1).to_string()));
                Body::Text(cut(&text, TEXT_MAX))
            }
        }
    };
    let now = clipboard::now();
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
    Some(Content { body, details })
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
