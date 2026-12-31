//! The text of the details, with a checkbox drawn in place of the markup of
//! each task, and marks behind what is found in it. These are no tags: GTK
//! takes long to change many, and only those in sight have to be drawn.

use super::styles::{Checkbox, Styles, in_sight};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{self as gtk, cairo, gdk, glib, graphene};
use std::cell::{OnceCell, Ref, RefCell};
use std::f64::consts::{FRAC_PI_2, PI};
use std::ops::Range;
use std::rc::Rc;

/// How much of the accent is behind what is found, and behind the place shown.
const MARKED: f32 = 0.25;
const SHOWN: f32 = 0.6;

/// The places found, in characters and in order.
#[derive(Default)]
pub struct Found {
    pub at: Vec<Range<i32>>,
    /// Which of them is shown.
    pub shown: usize,
}

impl Found {
    pub fn current(&self) -> Option<Range<i32>> {
        self.at.get(self.shown).cloned()
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Text {
        pub styles: OnceCell<Rc<Styles>>,
        pub found: RefCell<Found>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Text {
        const NAME: &'static str = "RnDetailsText";
        type Type = super::Text;
        type ParentType = gtk::TextView;
    }

    impl ObjectImpl for Text {}
    impl WidgetImpl for Text {}

    impl TextViewImpl for Text {
        fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
            let Some(styles) = self.styles.get() else {
                return;
            };
            let Some((faint, accent)) = styles.colors.get() else {
                return;
            };
            if layer == gtk::TextViewLayer::BelowText {
                mark(
                    &snapshot,
                    self.obj().upcast_ref(),
                    &self.found.borrow(),
                    accent,
                );
            } else {
                for checkbox in styles.checkboxes(self.obj().upcast_ref()) {
                    draw(&snapshot, &checkbox, &faint, &accent);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Text(ObjectSubclass<imp::Text>)
        @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl Text {
    pub fn new() -> Self {
        let this: Self = glib::Object::builder()
            .property("wrap-mode", gtk::WrapMode::WordChar)
            .build();
        let styles = Styles::follow(this.upcast_ref());
        styles.titled.set(true);
        let _ = this.imp().styles.set(styles);
        this
    }

    pub fn styles(&self) -> &Rc<Styles> {
        self.imp().styles.get().expect("set when it was made")
    }

    pub fn found(&self) -> Ref<'_, Found> {
        self.imp().found.borrow()
    }

    pub fn set_found(&self, found: Found) {
        self.imp().found.replace(found);
        self.queue_draw();
    }

    /// Shows the place that is `by` after the one shown, round from the last to
    /// the first; `None` if there is none.
    pub fn go(&self, by: isize) -> Option<Range<i32>> {
        let mut found = self.imp().found.borrow_mut();
        let count = found.at.len() as isize;
        if count > 0 {
            found.shown = (found.shown as isize + by).rem_euclid(count) as usize;
            self.queue_draw();
        }
        found.current()
    }
}

/// Marks those of the places `found` that are in sight.
fn mark(snapshot: &gtk::Snapshot, view: &gtk::TextView, found: &Found, accent: gdk::RGBA) {
    if found.at.is_empty() {
        return;
    }
    let seen = in_sight(view);
    let first = found.at.partition_point(|at| at.end <= *seen.start());
    let after = found.at.partition_point(|at| at.start < *seen.end());
    for i in first..after {
        let mut color = accent;
        color.set_alpha(if i == found.shown { SHOWN } else { MARKED });
        let mut iter = view.buffer().iter_at_offset(found.at[i].start);
        // One for each line that it is on, as wrapped.
        let mut place: Option<gdk::Rectangle> = None;
        for _ in found.at[i].clone() {
            let letter = view.iter_location(&iter);
            place = Some(match place {
                Some(place) if place.y() == letter.y() => place.union(&letter),
                Some(place) => {
                    fill(snapshot, &place, &color);
                    letter
                }
                None => letter,
            });
            iter.forward_char();
        }
        place.inspect(|place| fill(snapshot, place, &color));
    }
}

fn fill(snapshot: &gtk::Snapshot, place: &gdk::Rectangle, color: &gdk::RGBA) {
    let [x, y, width, height] =
        [place.x(), place.y(), place.width(), place.height()].map(|n| n as f32);
    snapshot.append_color(color, &graphene::Rect::new(x, y, width, height));
}

/// An empty box, or one filled with the tick left out of it.
fn draw(snapshot: &gtk::Snapshot, checkbox: &Checkbox, faint: &gdk::RGBA, accent: &gdk::RGBA) {
    let side = f64::from(checkbox.place.width());
    let cr = snapshot.append_cairo(&checkbox.place);
    cr.translate(checkbox.place.x().into(), checkbox.place.y().into());
    let line = (side / 11.0).max(1.0);
    let (near, far, radius) = (line, side - line, side / 6.0);
    let corners = [(far, near), (far, far), (near, far), (near, near)];
    for (i, (x, y)) in corners.into_iter().enumerate() {
        let inward = |at: f64| if at == near { at + radius } else { at - radius };
        let from = i as f64 * FRAC_PI_2 - FRAC_PI_2;
        cr.arc(inward(x), inward(y), radius, from, from + PI / 2.0);
    }
    cr.close_path();
    let color = if checkbox.done { accent } else { faint };
    let [r, g, b, a] = [color.red(), color.green(), color.blue(), color.alpha()].map(f64::from);
    cr.set_source_rgba(r, g, b, a);
    cr.set_line_width(line);
    if checkbox.done {
        let _ = cr.fill();
        cr.set_operator(cairo::Operator::Clear);
        cr.set_line_width(1.5 * line);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.move_to(0.28 * side, 0.52 * side);
        cr.line_to(0.44 * side, 0.68 * side);
        cr.line_to(0.73 * side, 0.34 * side);
    }
    let _ = cr.stroke();
}
