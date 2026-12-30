//! The calendar view's month grid and navigation controls.

use chrono::{Datelike, NaiveDate};
use gtk4::prelude::*;
use gtk4::{self as gtk, accessible, glib, pango};
use rn::calendar::{self, GRID_DAYS};
use std::cell::Cell;
use std::rc::Rc;

mod pick;

/// The most the month takes beside the day's list, at the default text size:
/// what its days need at their largest.
const MOST_BESIDE: f32 = 420.0;

#[derive(Clone, Copy)]
pub enum Move {
    Today,
    Days(i64),
    Months(i32),
    Pick(usize),
    To(NaiveDate),
}

pub struct Calendar {
    pub root: gtk::Box,
    date: Rc<Cell<NaiveDate>>,
    heading: gtk::Button,
    month: gtk::Label,
    selected_date: gtk::Label,
    selection: gtk::Box,
    pub clock: gtk::Label,
    /// Whether the date has room beside it for no more than a time asked for.
    pub tight: Cell<bool>,
    days: [gtk::Button; GRID_DAYS],
    /// What the grid has: the date selected, today, and the days with items.
    shown: Cell<Option<(NaiveDate, NaiveDate, [bool; GRID_DAYS])>>,
}

impl Calendar {
    /// `date_format` is how the selected date is written.
    pub fn new(
        navigate: impl Fn(Move) + 'static,
        add: impl Fn() + 'static,
        date_format: impl Fn() -> String + 'static,
    ) -> Self {
        let navigate: Rc<dyn Fn(Move)> = Rc::new(navigate);
        let date = Rc::new(Cell::new(calendar::today()));
        let button = |text: &str, name: &str, movement| {
            let button = gtk::Button::with_label(text);
            button.set_focusable(false);
            if !name.is_empty() {
                button.set_tooltip_text(Some(name));
                button.update_property(&[accessible::Property::Label(name)]);
            }
            let navigate = navigate.clone();
            button.connect_clicked(move |_| navigate(movement));
            button
        };

        let selected_date = gtk::Label::new(None);
        selected_date.set_hexpand(true);
        selected_date.set_xalign(0.0);
        selected_date.set_single_line_mode(true);
        selected_date.set_ellipsize(pango::EllipsizeMode::End);
        selected_date.set_max_width_chars(1);
        selected_date.add_css_class("calendar-selected-date");
        pick::Picker::attach(&selected_date, date.clone(), date_format, navigate.clone());
        let today = button("Today", "Go to today", Move::Today);
        today.add_css_class("calendar-today-button");
        let selection = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        selection.add_css_class("calendar-selection");
        selection.append(&selected_date);
        let clock = gtk::Label::new(None);
        clock.set_tooltip_text(Some("Current local time"));
        clock.set_single_line_mode(true);
        clock.set_ellipsize(pango::EllipsizeMode::End);
        clock.add_css_class("calendar-selected-date");
        selection.append(&clock);
        selection.append(&today);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        header.add_css_class("calendar-header");
        let heading = button("", "", Move::Today);
        heading.set_hexpand(true);
        heading.set_tooltip_text(Some("Go to today"));
        heading.add_css_class("calendar-heading");
        // Let the day grid set the width, including for longer month names.
        let month = gtk::Label::new(None);
        month.set_xalign(0.0);
        month.set_single_line_mode(true);
        month.set_ellipsize(pango::EllipsizeMode::End);
        month.set_max_width_chars(1);
        heading.set_child(Some(&month));
        header.append(&heading);
        header.append(&button("«", "Previous year", Move::Months(-12)));
        header.append(&button("‹", "Previous month", Move::Months(-1)));
        header.append(&button("›", "Next month", Move::Months(1)));
        header.append(&button("»", "Next year", Move::Months(12)));
        let new = gtk::Button::with_label("+");
        new.set_focusable(false);
        new.set_tooltip_text(Some("New note on this day (Alt+N)"));
        new.update_property(&[accessible::Property::Label("New note")]);
        new.connect_clicked(move |_| add());
        header.append(&new);

        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .column_spacing(6)
            .row_spacing(2)
            .build();
        for (i, name) in [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ]
        .into_iter()
        .enumerate()
        {
            let label = gtk::Label::new(Some(&name[..2]));
            label.add_css_class("calendar-weekday");
            label.update_property(&[accessible::Property::Label(name)]);
            grid.attach(&label, i as i32, 0, 1, 1);
        }
        let days = std::array::from_fn(|i| {
            let cell = button("", "", Move::Pick(i));
            cell.add_css_class("calendar-day");
            cell.set_halign(gtk::Align::Center);
            cell.set_hexpand(true);
            grid.attach(&cell, (i % 7) as i32, (i / 7 + 1) as i32, 1, 1);
            cell
        });
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
        panel.set_hexpand(true);
        panel.set_vexpand(true);
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.add_css_class("calendar-panel");
        panel.append(&header);
        panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        // Only the days scroll where they do not fit: the selected date and
        // the clock show nowhere else.
        let scroller = gtk::ScrolledWindow::builder()
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .child(&grid)
            .build();
        panel.append(&scroller);
        panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        panel.append(&selection);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&panel);
        Self {
            root,
            date,
            heading,
            month,
            selected_date,
            selection,
            clock,
            tight: Cell::new(false),
            days,
            shown: Cell::new(None),
        }
    }

    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn selection_texts(&self) -> [String; 3] {
        [
            self.selected_date.text().into(),
            self.clock.text().into(),
            String::new(),
        ]
    }

    pub fn date(&self) -> NaiveDate {
        self.date.get()
    }

    /// Sizes the grid for a window this large, with text `scale` times its
    /// default size, and with the day's list `beside` it or not.
    pub fn fit_window(&self, (width, height): (i32, i32), scale: f32, beside: bool) {
        // The day's list has the rest, which grows with the window.
        let most = (MOST_BESIDE * scale) as i32;
        let width = if beside {
            (width * 9 / 20).min(most)
        } else {
            width
        };
        self.root.set_width_request(if beside { width } else { -1 });
        self.root.set_hexpand(!beside);
        if beside {
            self.root.add_css_class("calendar-beside");
        } else {
            self.root.remove_css_class("calendar-beside");
        }
        self.selection.set_width_request((width - 48).clamp(0, 430));
        let [width, height] = [width, height].map(|side| (side as f32 / scale) as i32);
        if width < if beside { 280 } else { 380 } || height < 460 {
            self.root.add_css_class("calendar-compact");
        } else {
            self.root.remove_css_class("calendar-compact");
        }
        let (tall, large) = (height >= 565, if beside { 400 } else { 610 });
        if beside && tall && width < large {
            self.root.add_css_class("calendar-medium");
        } else {
            self.root.remove_css_class("calendar-medium");
        }
        if tall && width >= large {
            self.root.add_css_class("calendar-large");
            self.tight.set(false);
        } else {
            self.root.remove_css_class("calendar-large");
            self.tight.set(beside);
        }
    }

    pub fn destination(&self, direction: Move) -> Option<NaiveDate> {
        let date = self.date();
        match direction {
            Move::Today => Some(calendar::today()),
            Move::To(date) => Some(date).filter(|date| calendar::supported(*date)),
            Move::Days(days) => date.checked_add_signed(chrono::Duration::days(days)),
            Move::Months(months) if months < 0 => {
                date.checked_sub_months(chrono::Months::new(months.unsigned_abs()))
            }
            Move::Months(months) => date.checked_add_months(chrono::Months::new(months as u32)),
            Move::Pick(i) => Some(calendar::grid(date)[i]),
        }
        .filter(|date| calendar::supported(*date))
    }

    pub fn date_label(&self) -> glib::GString {
        self.selected_date.text()
    }

    pub fn set_date_label(&self, label: &str) {
        self.selected_date.set_text(label);
        self.selected_date.set_tooltip_text(Some(label));
    }

    /// Selects `date`; `planned` are the days of its grid with items.
    pub fn show(&self, date: NaiveDate, planned: [bool; GRID_DAYS]) {
        self.date.set(date);
        let today = calendar::today();
        let shown = Some((date, today, planned));
        if self.shown.replace(shown) == shown {
            return;
        }
        let month = date.format("%B %Y").to_string();
        self.month.set_text(&month);
        self.heading
            .update_property(&[accessible::Property::Label(&format!(
                "{month}, go to today"
            ))]);
        for ((cell, day), planned) in self.days.iter().zip(calendar::grid(date)).zip(planned) {
            cell.set_label(&day.day().to_string());
            cell.set_sensitive(calendar::supported(day));
            let mut name = day.format("%A, %B %-d, %Y").to_string();
            if planned {
                name.push_str(", has items");
            }
            cell.update_property(&[accessible::Property::Label(&name)]);
            for (class, enabled) in [
                ("other-month", day.month() != date.month()),
                ("today", day == today),
                ("selected", day == date),
                ("planned", planned),
            ] {
                if enabled {
                    cell.add_css_class(class);
                } else {
                    cell.remove_css_class(class);
                }
            }
        }
    }
}
