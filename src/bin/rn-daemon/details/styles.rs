//! How the details look while they are typed: tags for what their Markdown
//! says. GTK takes long to change many, so an edit changes only those that are
//! not right any more.

use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib, graphene, pango};
use rn::markdown::source::{self, Look};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::time::Duration;

/// Later ones win where they overlap.
const LOOKS: [Look; 13] = [
    Look::Quote,
    Look::Title,
    Look::Heading,
    Look::Subheading,
    Look::Bold,
    Look::Italic,
    Look::Code,
    Look::Strike,
    Look::Link,
    Look::Done,
    Look::Marker,
    Look::Task,
    Look::Edge,
];
/// The tag of an edge that is out of sight: too small to take any room. What
/// GTK calls invisible it leaves out of the line, and then puts a click on the
/// next letter inside of it.
const HIDDEN: &str = "Hidden";
/// That of the letter a checkbox is drawn over. It has the room for one.
const BOX: &str = "Box";
/// The side of a checkbox, to the height of a line.
const BOX_SIDE: f32 = 0.78;

/// Where something looks other than plain, in characters.
type Part = (i32, i32, Look);

/// Markup around a part of a line, and all it belongs to, in characters.
struct Edge {
    at: Range<i32>,
    whole: Range<i32>,
    /// With a checkbox in its place, rather than nothing.
    tick: bool,
    hidden: bool,
}

impl Edge {
    fn tag(&self) -> &'static str {
        if self.tick { BOX } else { HIDDEN }
    }
}

pub struct Checkbox {
    /// Where the letter is that ticks it off, in characters.
    pub at: i32,
    /// In the text, as it is scrolled.
    pub place: graphene::Rect,
    pub done: bool,
}

/// What of a text of `len` characters no edit has touched: so many from its
/// start, and so many up to its end.
#[derive(Clone, Copy)]
struct Untouched {
    head: i32,
    tail: i32,
    len: i32,
}

impl Untouched {
    /// Where `start..end` is once the text has `len` characters. An end of it
    /// that was edited is at that end of the edit.
    fn moved(self, start: i32, end: i32, len: i32) -> (i32, i32) {
        let tail = self.len - self.tail;
        let by = len - self.len;
        let start = match start >= tail {
            true => start + by,
            false => start.min(self.head),
        };
        let end = match end <= self.head {
            true => end,
            false => end.max(tail) + by,
        };
        (start, end)
    }
}

#[derive(Default)]
pub struct Styles {
    /// What the tags say, in order.
    parts: RefCell<Vec<Part>>,
    /// The edges of bold, italic, struck out text, code and links, hidden
    /// unless the cursor or the selection touches that text; and the markup of
    /// tasks, unless they touch it.
    edges: RefCell<Vec<Edge>>,
    /// Since the tags were right.
    untouched: Cell<Option<Untouched>>,
    /// During an edit that can have more than one part.
    editing: Cell<bool>,
    /// While the mouse selects, nothing may move under it.
    held: Cell<bool>,
    presses: Cell<u32>,
    /// The first line is a title, and no Markdown.
    pub titled: Cell<bool>,
    /// Of an empty checkbox, and of a ticked one.
    pub colors: Cell<Option<(gdk::RGBA, gdk::RGBA)>>,
    /// Of a checkbox.
    side: Cell<f32>,
}

impl Styles {
    /// Styles the text of `view` from now on.
    pub fn follow(view: &gtk::TextView) -> Rc<Self> {
        let (this, buffer) = (Rc::new(Self::default()), view.buffer());
        this.follow_buffer(&buffer);
        view.add_controller(holds(view, &this));
        this
    }

    fn follow_buffer(self: &Rc<Self>, buffer: &gtk::TextBuffer) {
        for look in LOOKS {
            buffer.tag_table().add(&tag(look));
        }
        let hidden = gtk::TextTag::builder().name(HIDDEN).scale(0.001).build();
        hidden.set_foreground_rgba(Some(&gdk::RGBA::TRANSPARENT));
        buffer.tag_table().add(&hidden);
        let letter = gtk::TextTag::builder().name(BOX).family("monospace");
        let letter = letter.foreground_rgba(&gdk::RGBA::TRANSPARENT).build();
        buffer.tag_table().add(&letter);
        let this = self.clone();
        buffer.connect_insert_text(move |buffer, at, _| {
            this.touch(buffer, at.offset(), at.offset());
        });
        let this = self.clone();
        buffer.connect_delete_range(move |buffer, from, to| {
            this.touch(buffer, from.offset(), to.offset());
        });
        let this = self.clone();
        buffer.connect_begin_user_action(move |_| this.editing.set(true));
        let this = self.clone();
        buffer.connect_end_user_action(move |buffer| {
            this.editing.set(false);
            this.style(buffer);
        });
        let this = self.clone();
        buffer.connect_changed(move |buffer| {
            if !this.editing.get() {
                this.style(buffer);
            }
        });
        let this = self.clone();
        buffer.connect_cursor_position_notify(move |buffer| {
            if !this.held.get() && this.untouched.get().is_none() {
                this.show_edges(buffer);
            }
        });
    }

    /// `from..to` is about to be edited.
    fn touch(&self, buffer: &gtk::TextBuffer, from: i32, to: i32) {
        let len = buffer.char_count();
        let whole = Untouched {
            head: len,
            tail: len,
            len,
        };
        let before = self.untouched.get().unwrap_or(whole);
        self.untouched.set(Some(Untouched {
            head: before.head.min(from),
            tail: before.tail.min(len - to),
            len: before.len,
        }));
    }

    /// Has every part of the text look like what it says.
    fn style(&self, buffer: &gtk::TextBuffer) {
        let Some(untouched) = self.untouched.take() else {
            return;
        };
        let (start, end) = buffer.bounds();
        let text = buffer.text(&start, &end, true);
        let looks = match text.find('\n').unwrap_or(text.len()) {
            title if self.titled.get() => {
                let body = (title + 1).min(text.len());
                let looks = source::looks(&text[body..]).into_iter();
                let looks = looks.map(|(at, look)| (at.start + body..at.end + body, look));
                [(0..title, Look::Title)].into_iter().chain(looks).collect()
            }
            _ => source::looks(&text),
        };
        // GTK counts characters.
        let mut at = vec![0; text.len() + 1];
        let mut len = 0;
        for (byte, _) in text.char_indices() {
            at[byte] = len;
            len += 1;
        }
        at[text.len()] = len;
        let mut parts: Vec<Part> = looks
            .iter()
            .map(|(range, look)| (at[range.start], at[range.end], *look))
            .collect();
        parts.sort_unstable();
        let mut before = self.parts.take();
        for (start, end, _) in &mut before {
            (*start, *end) = untouched.moved(*start, *end, len);
        }
        before.sort_unstable();
        let edited = untouched.head..len - untouched.tail;
        let stale = stale(edited, &before, &parts);

        let iter = |at| buffer.iter_at_offset(at);
        buffer.remove_all_tags(&iter(stale.start), &iter(stale.end));
        for (start, end, look) in &parts {
            let (start, end) = (*start.max(&stale.start), *end.min(&stale.end));
            if start < end {
                buffer.apply_tag_by_name(&format!("{look:?}"), &iter(start), &iter(end));
            }
        }
        let hidden = self.edges.take().into_iter().filter(|edge| edge.hidden);
        let hidden = hidden.map(|edge| untouched.moved(edge.at.start, edge.at.end, len));
        let hidden: HashSet<(i32, i32)> = hidden.collect();
        let edges = source::edges(&looks).into_iter().map(|edge| {
            let mut edge = Edge {
                at: at[edge.at.start]..at[edge.at.end],
                whole: at[edge.whole.start]..at[edge.whole.end],
                tick: edge.tick,
                hidden: false,
            };
            let (start, end) = (edge.at.start, edge.at.end);
            edge.hidden = hidden.contains(&(start, end));
            if edge.hidden && start < stale.end && stale.start < end {
                buffer.remove_tag_by_name(edge.tag(), &iter(start), &iter(end));
                edge.hidden = false;
            }
            edge
        });
        self.edges.replace(edges.collect());
        self.parts.replace(parts);
        self.show_edges(buffer);
    }

    fn show_edges(&self, buffer: &gtk::TextBuffer) {
        let cursor = buffer.cursor_position();
        let selected = buffer.selection_bounds();
        let (from, to) =
            selected.map_or((cursor, cursor), |(from, to)| (from.offset(), to.offset()));
        for edge in self.edges.borrow_mut().iter_mut() {
            let hide = edge.whole.end < from || to < edge.whole.start;
            if hide == edge.hidden {
                continue;
            }
            edge.hidden = hide;
            let start = buffer.iter_at_offset(edge.at.start);
            let end = buffer.iter_at_offset(edge.at.end);
            match hide {
                true => buffer.apply_tag_by_name(edge.tag(), &start, &end),
                false => buffer.remove_tag_by_name(edge.tag(), &start, &end),
            }
        }
    }

    /// The mouse is done.
    pub fn release(&self, buffer: &gtk::TextBuffer) {
        if self.held.replace(false) {
            self.show_edges(buffer);
        }
    }

    /// The checkboxes in sight.
    pub fn checkboxes(&self, view: &gtk::TextView) -> Vec<Checkbox> {
        let (seen, side) = (in_sight(view), self.side.get());
        let edges = self.edges.borrow();
        let ticks = edges.iter().filter(|edge| edge.tick && edge.hidden);
        let ticks = ticks.filter(|edge| seen.contains(&edge.at.start));
        let checkbox = |edge: &Edge| {
            let iter = view.buffer().iter_at_offset(edge.at.start);
            let letter = view.iter_location(&iter);
            let top = letter.y() as f32 + ((letter.height() as f32 - side) / 2.0).round();
            Checkbox {
                at: edge.at.start,
                place: graphene::Rect::new(letter.x() as f32, top, side, side),
                done: iter.char() != ' ',
            }
        };
        ticks.map(checkbox).collect()
    }

    /// The address that the link at `at` opens.
    pub fn link_at(&self, buffer: &gtk::TextBuffer, at: &gtk::TextIter) -> Option<String> {
        if !is_link(at) {
            return None;
        }
        let start = match self.titled.get() {
            true => buffer.iter_at_line(1)?,
            false => buffer.start_iter(),
        };
        let text = buffer.text(&start, &buffer.end_iter(), true);
        source::link_at(&text, buffer.text(&start, at, true).len())
    }

    /// Has links and ticked checkboxes be `accent`, the faint parts go with
    /// the color of the text, and checkboxes with its size.
    pub fn match_text(&self, view: &gtk::TextView, accent: gdk::RGBA) {
        let mut faint = view.color();
        faint.set_alpha(0.45);
        self.colors.set(Some((faint, accent)));
        let tag = |name: &str| view.buffer().tag_table().lookup(name).expect("a tag");
        for look in [Look::Marker, Look::Task, Look::Edge, Look::Done] {
            tag(&format!("{look:?}")).set_foreground_rgba(Some(&faint));
        }
        tag("Link").set_foreground_rgba(Some(&accent));

        let context = view.pango_context();
        let metrics = context.metrics(None, None);
        let height = (metrics.ascent() + metrics.descent()) / pango::SCALE;
        let side = (height as f32 * BOX_SIDE).round();
        self.side.set(side);
        let letter = view.create_pango_layout(Some("x"));
        let mut font = context.font_description().unwrap_or_default();
        font.set_family("monospace");
        letter.set_font_description(Some(&font));
        tag(BOX).set_letter_spacing(side as i32 * pango::SCALE - letter.size().0);
    }
}

/// The lines in sight, in characters.
pub fn in_sight(view: &gtk::TextView) -> RangeInclusive<i32> {
    let seen = view.visible_rect();
    let first = view.line_at_y(seen.y()).0.offset();
    let mut last = view.line_at_y(seen.y() + seen.height()).0;
    last.forward_to_line_end();
    first..=last.offset()
}

pub fn is_link(at: &gtk::TextIter) -> bool {
    let tags = at.tags();
    tags.iter()
        .any(|tag| tag.name().is_some_and(|name| name == "Link"))
}

/// `edited`, and with it every part that is only in one of `before` and `now`,
/// both in order: outside of it the tags are right.
fn stale(edited: Range<i32>, before: &[Part], now: &[Part]) -> Range<i32> {
    let (mut before, mut now) = (before.iter().peekable(), now.iter().peekable());
    let mut stale = edited;
    loop {
        let changed = match (before.peek(), now.peek()) {
            (Some(old), Some(new)) if old == new => {
                before.next();
                now.next();
                continue;
            }
            (Some(old), Some(new)) if old > new => now.next(),
            (Some(_), _) => before.next(),
            (None, _) => now.next(),
        };
        let Some((start, end, _)) = changed else {
            return stale;
        };
        stale = stale.start.min(*start)..stale.end.max(*end);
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
        Look::Link => tag.set_underline(pango::Underline::Single),
        Look::Marker | Look::Task | Look::Edge => {
            tag.set_strikethrough(false);
            tag.set_underline(pango::Underline::None);
        }
    }
    tag
}

/// Holds the edges from a press of the mouse until no second one can follow:
/// it has to find the word where the first one did.
fn holds(view: &gtk::TextView, styles: &Rc<Styles>) -> gtk::EventControllerLegacy {
    let events = gtk::EventControllerLegacy::new();
    events.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (buffer, styles) = (view.buffer(), styles.clone());
    let wait = view.settings().gtk_double_click_time().max(0) as u64;
    events.connect_event(move |_, event| {
        match event.event_type() {
            gdk::EventType::ButtonPress => {
                styles.held.set(true);
                styles.presses.set(styles.presses.get() + 1);
            }
            gdk::EventType::ButtonRelease => {
                let (buffer, styles, press) =
                    (buffer.clone(), styles.clone(), styles.presses.get());
                glib::timeout_add_local_once(Duration::from_millis(wait), move || {
                    if styles.presses.get() == press {
                        styles.release(&buffer);
                    }
                });
            }
            _ => {}
        }
        glib::Propagation::Proceed
    });
    events
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The names of the tags on each character.
    fn tags(buffer: &gtk::TextBuffer) -> Vec<Vec<String>> {
        let tags = |at| {
            let tags = buffer.iter_at_offset(at).tags().into_iter();
            let mut names: Vec<String> = tags.map(|tag| tag.name().unwrap().into()).collect();
            names.sort();
            names
        };
        (0..buffer.char_count()).map(tags).collect()
    }

    /// Any edits leave the tags of a text that was never edited. For the one
    /// test that has GTK (see `rows`).
    pub fn an_edited_text_looks_like_a_new_one() {
        for titled in [false, true] {
            edit_at_random(titled);
        }
        let text = gtk::TextBuffer::new(None);
        follow(&text, true);
        text.set_text("**a**\n**b**");
        let tags = tags(&text);
        assert!(tags[..5].iter().all(|tags| *tags == ["Title"]), "{tags:?}");
        assert!(tags[8].contains(&"Bold".to_string()), "{tags:?}");
    }

    fn follow(buffer: &gtk::TextBuffer, titled: bool) {
        let styles = Rc::new(Styles::default());
        styles.titled.set(titled);
        styles.follow_buffer(buffer);
    }

    fn edit_at_random(titled: bool) {
        const TYPED: [&str; 24] = [
            "a",
            " ",
            "*",
            "**",
            "`",
            "~~",
            "\n",
            "\n\n",
            "- [x] ",
            "- ",
            "# ",
            "> ",
            "ž",
            "```\n",
            "**b**",
            "*c d*",
            "`e`",
            "***",
            "- [ ] ",
            "1. [ ] ",
            "[f](http://g)",
            "[",
            "](http://h) ",
            "https://i_j_",
        ];
        let mut seed: u32 = 7;
        let mut random = move |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % below
        };
        let edited = gtk::TextBuffer::new(None);
        follow(&edited, titled);
        for step in 0..2500 {
            let len = edited.char_count() as usize;
            let mut at = || random(len + 1) as i32;
            let (mut from, to, cursor, bound) = (at(), at(), at(), at());
            if random(2) == 0 {
                from = edited.cursor_position();
            }
            let near = from + random(4) as i32;
            let to = if len > 120 { to } else { near };
            let (mut start, mut end) = (edited.iter_at_offset(from), edited.iter_at_offset(to));
            start.order(&mut end);
            let together = random(2) == 0;
            if together {
                edited.begin_user_action();
            }
            if random(3) == 0 || len > 120 {
                edited.delete(&mut start, &mut end);
            }
            if random(4) > 0 {
                edited.insert(&mut start, TYPED[random(TYPED.len())]);
            }
            if together {
                edited.end_user_action();
            }
            let bound = if random(3) == 0 { bound } else { cursor };
            let select = |buffer: &gtk::TextBuffer| {
                buffer.select_range(
                    &buffer.iter_at_offset(cursor),
                    &buffer.iter_at_offset(bound),
                );
            };
            select(&edited);
            let (start, end) = edited.bounds();
            let text = edited.text(&start, &end, true);
            let new = gtk::TextBuffer::new(None);
            follow(&new, titled);
            new.set_text(&text);
            select(&new);
            assert_eq!(tags(&edited), tags(&new), "step {step}: {text:?}");
        }
    }
}
