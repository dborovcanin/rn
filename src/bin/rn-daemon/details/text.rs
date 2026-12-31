//! The text of the details, with a checkbox drawn in place of the markup of
//! each task.

use super::styles::{Checkbox, Styles};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{self as gtk, cairo, gdk, glib};
use std::cell::OnceCell;
use std::f64::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Text {
        pub styles: OnceCell<Rc<Styles>>,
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
            let colors = styles.colors.get();
            if let (gtk::TextViewLayer::AboveText, Some((faint, accent))) = (layer, colors) {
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
