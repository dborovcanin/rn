//! "Are you sure?": a card over the dimmed window, asking before a quick
//! action with `warning = true`. The search field keeps the keyboard focus;
//! the launcher passes the keys on, so nothing is typed behind the card.

use crate::icons;
use crate::rows::Icon;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use std::cell::Cell;
use std::rc::Rc;

const WIDTH: i32 = 400;
const ICON_SIZE: i32 = 32;

pub struct Dialog {
    /// Covers the window, dimming it; the card is in its middle.
    pub root: gtk::CenterBox,
    icon: gtk::Image,
    text: gtk::Label,
    cancel: gtk::Button,
    run: gtk::Button,
    /// Whether Return runs the action instead of cancelling.
    on_run: Cell<bool>,
}

impl Dialog {
    /// `answer` is called with true to run, for a click; a click beside the
    /// card cancels.
    pub fn new(answer: impl Fn(bool) + 'static) -> Rc<Self> {
        let answer = Rc::new(answer);
        let label = |text: &str, class: &str| {
            let label = gtk::Label::new(Some(text));
            label.add_css_class(class);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_justify(gtk::Justification::Center);
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            label
        };
        let button = |class: &str, runs: bool| {
            let button = gtk::Button::new();
            button.add_css_class(class);
            button.set_focusable(false);
            let answer = answer.clone();
            button.connect_clicked(move |_| answer(runs));
            button
        };
        let icon = gtk::Image::new();
        icon.set_pixel_size(ICON_SIZE);
        icon.add_css_class("dialog-icon");
        icon.set_halign(gtk::Align::Center);
        let text = label("", "dialog-text");
        text.set_lines(3);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let (cancel, run) = (button("dialog-cancel", false), button("dialog-run", true));
        cancel.set_label("Cancel");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_homogeneous(true);
        buttons.append(&cancel);
        buttons.append(&run);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("dialog");
        card.set_valign(gtk::Align::Center);
        card.set_size_request(WIDTH, -1);
        // Not as wide as the window, which the labels would ask for.
        card.set_hexpand(false);
        card.append(&icon);
        card.append(&label("Are you sure?", "dialog-title"));
        card.append(&text);
        card.append(&buttons);

        let root = gtk::CenterBox::new();
        root.add_css_class("dialog-shade");
        root.set_center_widget(Some(&card));
        root.set_visible(false);
        let click = gtk::GestureClick::new();
        let shade = root.clone();
        click.connect_released(move |_, _, x, y| {
            let hit = shade.pick(x, y, gtk::PickFlags::DEFAULT);
            if hit.is_some_and(|w| w == *shade.upcast_ref::<gtk::Widget>()) {
                answer(false);
            }
        });
        root.add_controller(click);
        Rc::new(Self {
            root,
            icon,
            text,
            cancel,
            run,
            on_run: Cell::new(false),
        })
    }

    /// Asks about the action `title`, `text` saying what it runs. Cancel is
    /// selected, so a second Return changes nothing.
    pub fn ask(&self, title: &str, text: &str, icon: &Icon) {
        self.run.set_label(title);
        if let Some(label) = self.run.child().and_downcast::<gtk::Label>() {
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
        match icon {
            Icon::Path(path) => {
                let icon = icons::file(path.as_ref(), ICON_SIZE, self.icon.scale_factor());
                self.icon.set_paintable(Some(&icon));
            }
            Icon::Name(name) => icons::set(&self.icon, &[name]),
            _ => {}
        }
        self.text.set_text(text);
        self.text.set_visible(!text.is_empty());
        self.select(false);
        self.root.set_visible(true);
    }

    pub fn close(&self) {
        self.root.set_visible(false);
    }

    pub fn is_open(&self) -> bool {
        self.root.get_visible()
    }

    pub fn select(&self, run: bool) {
        self.on_run.set(run);
        for (button, selected) in [(&self.cancel, !run), (&self.run, run)] {
            if selected {
                button.add_css_class("selected");
            } else {
                button.remove_css_class("selected");
            }
        }
    }

    pub fn on_run(&self) -> bool {
        self.on_run.get()
    }

    /// The question and the buttons as rows, for `rn rows`.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn texts(&self) -> Vec<[String; 3]> {
        let button = |button: &gtk::Button, selected: bool| {
            let mark = if selected { "*" } else { "" };
            let label = button.label().unwrap_or_default();
            [label.into(), String::new(), mark.into()]
        };
        vec![
            [
                "Are you sure?".into(),
                self.text.text().into(),
                String::new(),
            ],
            button(&self.cancel, !self.on_run()),
            button(&self.run, self.on_run()),
        ]
    }
}
