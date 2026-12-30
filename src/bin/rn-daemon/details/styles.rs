//! How the details look while they are typed: tags for what their Markdown
//! says.

use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib, pango};
use rn::markdown::source::{self, Look};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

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

/// Styles the text of `view` from now on.
pub fn follow(view: &gtk::TextView) -> Rc<Edges> {
    for look in LOOKS {
        view.buffer().tag_table().add(&tag(look));
    }
    let hidden = gtk::TextTag::builder().name(HIDDEN).scale(0.001).build();
    hidden.set_foreground_rgba(Some(&gdk::RGBA::TRANSPARENT));
    view.buffer().tag_table().add(&hidden);
    let edges = Rc::new(Edges::default());
    let styled = edges.clone();
    view.buffer()
        .connect_changed(move |buffer| style(buffer, &styled));
    let near = edges.clone();
    view.buffer().connect_cursor_position_notify(move |buffer| {
        if !near.held.get() {
            near.show(buffer);
        }
    });
    view.add_controller(holds(view, &edges));
    edges
}

/// Has the faint parts of `view` go with the color of its text.
pub fn match_color(view: &gtk::TextView) {
    let mut faint = view.color();
    faint.set_alpha(0.45);
    for look in [Look::Marker, Look::Edge, Look::Done] {
        let tag = view.buffer().tag_table().lookup(&format!("{look:?}"));
        tag.expect("a tag").set_foreground_rgba(Some(&faint));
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
pub struct Edges {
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
    pub fn release(&self, buffer: &gtk::TextBuffer) {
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
