//! The right side of the clipboard and files views, as in vicinae: the
//! selected entry whole (text, the files of a file copy, or the picture), or
//! what a file holds (see `file_preview`), above its details. Pictures are
//! decoded at 1024 px at most and only while shown, and dropped when the
//! preview changes or the window hides.

use crate::{file_preview, icons};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib, pango};
use rn::clipboard::preview::{self, Body, Content};
use rn::clipboard::{Entry, human_size};
use rn::dir_size::{self, Progress, Size};
use rn::rank::Ranker;
use rn::theme::Color;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// A file's icon, in pixels.
const ICON_SIZE: i32 = 128;
/// A folder is counted once it stays selected this long.
const COUNT_AFTER: Duration = Duration::from_millis(150);
/// How often the size counted so far is shown.
const COUNT_SHOWN_EVERY: Duration = Duration::from_millis(250);
/// Previews read at once: a big picture passed on the way does not hold up
/// the one selected now.
const LOADS: usize = 2;

/// What to show.
pub enum Source {
    /// A clipboard entry, with what matches the query marked.
    Entry(Entry, String),
    File(PathBuf),
}

pub struct Preview {
    pub root: gtk::Box,
    stack: gtk::Stack,
    text: gtk::TextView,
    match_tag: gtk::TextTag,
    ranker: Rc<RefCell<Ranker>>,
    picture: gtk::Picture,
    icon: gtk::Image,
    empty: gtk::Label,
    details: gtk::Box,
    turns: Cell<Turns>,
    pending: RefCell<Option<(u64, Source)>>,
    /// The file shown or being read, not to be read again on every key.
    file: RefCell<Option<PathBuf>>,
    /// Where the shown folder's size goes, and its count while it runs.
    size_label: RefCell<Option<gtk::Label>>,
    counting: RefCell<Option<Arc<Progress>>>,
    /// Sizes counted before, shown until they are counted again: nothing
    /// cheap tells that something deep in a folder changed.
    sizes: RefCell<Sizes>,
    loading: Cell<usize>,
}

/// Which of the previews asked for may show. One that is ready after the
/// selection moved on still does, so that holding an arrow key shows what it
/// passes, but never over a newer one or after the preview was cleared.
#[derive(Clone, Copy, Default)]
struct Turns {
    asked: u64,
    shown: u64,
}

impl Turns {
    fn ask(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }

    /// Whether the preview asked for as `turn` shows, now that it is ready.
    fn show(&mut self, turn: u64) -> bool {
        let newer = turn > self.shown;
        self.shown = self.shown.max(turn);
        newer
    }

    /// Nothing asked for so far shows any more.
    fn clear(&mut self) {
        self.shown = self.asked;
    }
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
        let icon = gtk::Image::new();
        icon.set_pixel_size(ICON_SIZE);
        let empty = gtk::Label::new(None);
        empty.add_css_class("subtitle");
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(&text_scroll, Some("text"));
        stack.add_named(&picture, Some("image"));
        stack.add_named(&icon, Some("icon"));
        stack.add_named(&empty, Some("empty"));
        let details = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        details.set_homogeneous(true);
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
            icon,
            empty,
            details,
            turns: Cell::default(),
            pending: RefCell::default(),
            file: RefCell::default(),
            size_label: RefCell::default(),
            counting: RefCell::default(),
            sizes: RefCell::default(),
            loading: Cell::new(0),
        })
    }

    pub fn set_match_color(&self, color: Color) {
        self.match_tag.set_foreground(Some(&color.hex()));
    }

    /// How many folder sizes are remembered; 0 for no limit.
    pub fn set_sizes_kept(&self, limit: usize) {
        self.sizes.borrow_mut().limit = limit;
    }

    /// The text shown while nothing is selected.
    pub fn set_empty_text(&self, text: &str) {
        self.empty.set_text(text);
    }

    pub fn request(self: &Rc<Self>, source: Option<Source>) {
        let file = match &source {
            Some(Source::File(path)) => Some(path.clone()),
            _ => None,
        };
        if file.is_some() && *self.file.borrow() == file {
            return;
        }
        let Some(source) = source else {
            self.clear();
            return;
        };
        self.leave();
        self.file.replace(file);
        let mut turns = self.turns.get();
        self.pending.replace(Some((turns.ask(), source)));
        self.turns.set(turns);
        self.load_pending();
    }

    fn load_pending(self: &Rc<Self>) {
        if self.loading.get() == LOADS {
            return;
        }
        let Some((turn, source)) = self.pending.borrow_mut().take() else {
            return;
        };
        self.loading.set(self.loading.get() + 1);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (content, query) = gio::spawn_blocking(move || match source {
                Source::Entry(entry, query) => (preview::read(&rn::dirs::data(), &entry), query),
                Source::File(path) => (file_preview::read(&path), String::new()),
            })
            .await
            .unwrap_or_default();
            if let Some(this) = weak.upgrade() {
                this.loading.set(this.loading.get() - 1);
                let mut turns = this.turns.get();
                if turns.show(turn) {
                    this.show(content, &query);
                    if turn == turns.asked {
                        this.count_folder();
                    }
                }
                this.turns.set(turns);
                this.load_pending();
            }
        });
    }

    /// Counts the size of the folder shown, if it is one, on threads of its
    /// own until something else is selected or the window hides.
    fn count_folder(self: &Rc<Self>) {
        let (Some(label), Some(path)) =
            (self.size_label.borrow().clone(), self.file.borrow().clone())
        else {
            return;
        };
        let known = self.sizes.borrow().get(&path);
        if let Some(size) = known {
            set_value(&label, &size_text(size));
        }
        let progress = Arc::new(Progress::default());
        self.counting.replace(Some(progress.clone()));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            glib::timeout_future(COUNT_AFTER).await;
            if progress.is_stopped() {
                return;
            }
            let (done, counted) = async_channel::bounded(1);
            let (dir, shared) = (path.clone(), progress.clone());
            std::thread::spawn(move || {
                // This thread and those it starts, not the daemon.
                rn::index::be_idle();
                let _ = done.send_blocking(dir_size::measure(&dir, &shared));
            });
            let size = loop {
                match glib::future_with_timeout(COUNT_SHOWN_EVERY, counted.recv()).await {
                    Ok(size) => break size.ok().flatten(),
                    Err(_) if progress.is_stopped() => return,
                    Err(_) if known.is_none() => {
                        set_value(&label, &format!("{}…", human_size(progress.bytes())));
                    }
                    Err(_) => {}
                }
            };
            let Some(this) = weak.upgrade().filter(|_| !progress.is_stopped()) else {
                return;
            };
            let Some(size) = size else {
                return set_value(&label, "Unknown");
            };
            set_value(&label, &size_text(size));
            this.sizes.borrow_mut().insert(path, size);
        });
    }

    fn show(&self, content: Option<Content>, query: &str) {
        self.clear_widgets();
        let Some(Content {
            body,
            details,
            columns,
            rows,
        }) = content
        else {
            self.stack.set_visible_child_name("empty");
            return;
        };
        match body {
            Body::Icon(content_type) => {
                icons::set_for_type(&self.icon, &content_type);
                self.stack.set_visible_child_name("icon");
            }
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
        for column in details.chunks(details.len().div_ceil(columns).max(1)) {
            let grid = gtk::Grid::builder()
                .column_spacing(12)
                .row_spacing(4)
                .build();
            for (row, (name, value)) in column.iter().enumerate() {
                let key = gtk::Label::new(Some(name));
                key.set_xalign(0.0);
                key.add_css_class("subtitle");
                let label = gtk::Label::new(None);
                label.set_xalign(0.0);
                label.set_hexpand(true);
                // Both ends of a long path say something.
                label.set_ellipsize(pango::EllipsizeMode::Middle);
                set_value(&label, value);
                grid.attach(&key, 0, row as i32, 1, 1);
                grid.attach(&label, 1, row as i32, 1, 1);
                if *name == file_preview::FOLDER_SIZE {
                    self.size_label.replace(Some(label));
                }
            }
            for row in column.len()..rows {
                grid.attach(&gtk::Label::new(None), 0, row as i32, 1, 1);
            }
            self.details.append(&grid);
        }
    }

    /// Drops the shown content: the picture's texture and the text.
    pub fn clear(&self) {
        self.leave();
        let mut turns = self.turns.get();
        turns.clear();
        self.turns.set(turns);
        self.show(None, "");
    }

    /// Stops what goes on for the file selected until now.
    fn leave(&self) {
        self.pending.borrow_mut().take();
        self.file.borrow_mut().take();
        if let Some(progress) = self.counting.borrow_mut().take() {
            progress.stop();
        }
    }

    fn clear_widgets(&self) {
        self.picture.set_paintable(None::<&gtk4::gdk::Paintable>);
        self.icon.clear();
        self.text.buffer().set_text("");
        self.size_label.borrow_mut().take();
        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
    }
}

/// Folder sizes, the one counted last at the end; at most `limit`, or any
/// number for 0.
#[derive(Default)]
struct Sizes {
    list: Vec<(PathBuf, Size)>,
    limit: usize,
}

impl Sizes {
    fn get(&self, path: &Path) -> Option<Size> {
        self.list.iter().find(|(p, _)| p == path).map(|(_, s)| *s)
    }

    fn insert(&mut self, path: PathBuf, size: Size) {
        self.list.retain(|(p, _)| *p != path);
        self.list.push((path, size));
        if self.limit > 0 && self.list.len() > self.limit {
            self.list.remove(0);
        }
    }
}

/// A detail's value, whole in the tooltip.
fn set_value(label: &gtk::Label, value: &str) {
    label.set_text(value);
    label.set_tooltip_text(Some(value));
}

fn size_text(size: Size) -> String {
    let text = human_size(size.bytes);
    if size.complete {
        text
    } else {
        format!("{text}, without what cannot be read")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_previews_show_in_order_until_cleared() {
        let mut turns = Turns::default();
        let [a, b, c] = [(); 3].map(|()| turns.ask());
        assert!(turns.show(a), "passed, but nothing newer is shown");
        assert!(turns.show(c));
        assert!(!turns.show(b), "older than what is shown");
        let d = turns.ask();
        turns.clear();
        assert!(!turns.show(d), "cleared while it was read");
        let e = turns.ask();
        assert!(turns.show(e));
    }

    #[test]
    fn the_oldest_folder_size_goes_first() {
        let size = |bytes| Size {
            bytes,
            complete: true,
        };
        let mut sizes = Sizes {
            limit: 2,
            ..Sizes::default()
        };
        // Counted again, `a` is newer than `b`.
        for (path, bytes) in [("a", 1), ("b", 2), ("a", 3), ("c", 4)] {
            sizes.insert(path.into(), size(bytes));
        }
        assert_eq!(sizes.get(Path::new("a")), Some(size(3)));
        assert_eq!(sizes.get(Path::new("b")), None);
        assert_eq!(sizes.get(Path::new("c")), Some(size(4)));

        sizes.limit = 0;
        sizes.insert("d".into(), size(5));
        assert_eq!(sizes.list.len(), 3, "0 is no limit");
    }
}
