//! The strip under the list, as in vicinae: the time, the date and a view's
//! status on the left, what the keys do to the selected row on the right. Shown
//! with the list, not in the compact window; the clock ticks only while shown.

use gtk4::prelude::*;
use gtk4::{self as gtk, glib, pango};
use std::cell::{Cell, Ref, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// A key hint: what it does, then the keys, each drawn as a cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub label: &'static str,
    pub keys: &'static [&'static str],
}

pub const fn hint(label: &'static str, keys: &'static [&'static str]) -> Hint {
    Hint { label, keys }
}

pub struct Footer {
    pub root: gtk::Box,
    clock: gtk::Label,
    weather_separator: gtk::Separator,
    /// Home's weather by the clock: its icon and temperature.
    weather: gtk::Box,
    weather_icon: gtk::Image,
    /// The weather icon's name, for `rn footer`.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    weather_icon_name: RefCell<String>,
    weather_label: gtk::Label,
    date: gtk::Label,
    status_separator: gtk::Separator,
    status: gtk::Label,
    hints: gtk::Box,
    shown: RefCell<Vec<Hint>>,
    /// GLib's `g_date_time_format` codes; empty hides the clock.
    format: Rc<RefCell<String>>,
    date_format: Rc<RefCell<String>>,
    show_date: Cell<bool>,
    clock_active: Cell<bool>,
    tick: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Footer {
    pub fn new() -> Self {
        let clock = gtk::Label::new(None);
        clock.add_css_class("clock");
        clock.set_single_line_mode(true);
        clock.set_ellipsize(pango::EllipsizeMode::End);
        let weather_separator = separator();
        weather_separator.set_visible(false);
        let date = gtk::Label::new(None);
        date.add_css_class("date");
        date.set_single_line_mode(true);
        date.set_ellipsize(pango::EllipsizeMode::End);
        date.set_visible(false);
        let status_separator = separator();
        status_separator.set_visible(false);
        let weather_icon = gtk::Image::new();
        weather_icon.set_pixel_size(16);
        let weather_label = gtk::Label::new(None);
        let weather = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        weather.add_css_class("weather");
        weather.append(&weather_icon);
        weather.append(&weather_label);
        weather.set_visible(false);
        let status = gtk::Label::new(None);
        status.add_css_class("status");
        status.set_single_line_mode(true);
        status.set_ellipsize(pango::EllipsizeMode::End);
        status.set_visible(false);
        let hints = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        hints.set_hexpand(true);
        hints.set_halign(gtk::Align::End);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("footer");
        root.append(&clock);
        root.append(&date);
        root.append(&weather_separator);
        root.append(&weather);
        root.append(&status_separator);
        root.append(&status);
        root.append(&hints);
        Self {
            root,
            clock,
            weather_separator,
            weather,
            weather_icon,
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            weather_icon_name: RefCell::default(),
            weather_label,
            date,
            status_separator,
            status,
            hints,
            shown: RefCell::default(),
            format: Rc::default(),
            date_format: Rc::default(),
            show_date: Cell::new(false),
            clock_active: Cell::new(false),
            tick: Rc::default(),
        }
    }

    pub fn set_formats(&self, config: &rn::config::Footer) {
        self.date_format.replace(config.date_format.clone());
        self.format.replace(config.time_format.clone());
        self.show_date.set(config.show_date);
        self.date.set_visible(config.show_date);
        if self.clock_active.get() {
            self.start_clock();
        }
    }

    pub fn on_clock_tick(&self, update: impl Fn() + 'static) {
        self.clock.connect_label_notify(move |_| update());
    }

    pub fn local_time(&self, time: chrono::DateTime<chrono::Local>) -> String {
        glib::DateTime::from_unix_local(time.timestamp())
            .map(|t| format_time(&t, &self.format.borrow()))
            .unwrap_or_default()
    }

    pub fn date_format(&self) -> Ref<'_, str> {
        Ref::map(self.date_format.borrow(), String::as_str)
    }

    pub fn format_date(&self, date: chrono::NaiveDate) -> String {
        use chrono::Datelike;

        glib::DateTime::from_utc(
            date.year(),
            date.month() as i32,
            date.day() as i32,
            0,
            0,
            0.0,
        )
        .map(|date| format_time(&date, &self.date_format()))
        .unwrap_or_default()
    }

    /// Shows the time and the date and keeps them current until `stop_clock`.
    pub fn start_clock(&self) {
        self.stop_clock();
        self.clock_active.set(true);
        tick(
            self.clock.clone(),
            self.format.clone(),
            self.show_date
                .get()
                .then(|| (self.date.clone(), self.date_format.clone())),
            self.tick.clone(),
        );
        self.update_separators();
    }

    pub fn stop_clock(&self) {
        self.clock_active.set(false);
        if let Some(source) = self.tick.borrow_mut().take() {
            source.remove();
        }
    }

    /// Home's weather after the date: an icon name and the temperature;
    /// None hides it.
    pub fn set_weather(&self, reading: Option<(&str, &str)>) {
        if let Some((icon, text)) = reading {
            crate::icons::set(&self.weather_icon, &[icon]);
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            self.weather_icon_name.replace(icon.into());
            self.weather_label.set_text(text);
        }
        self.weather.set_visible(reading.is_some());
        self.update_separators();
    }

    /// Text after the weather, such as the clipboard's count; empty hides it.
    pub fn status(&self) -> String {
        self.status.text().into()
    }

    pub fn set_status(&self, text: &str) {
        self.status.set_text(text);
        self.status
            .set_tooltip_text((!text.is_empty()).then_some(text));
        self.status.set_visible(!text.is_empty());
        self.update_separators();
    }

    fn update_separators(&self) {
        // The clock starts before the window is shown. Use each field's
        // visibility property so a hidden parent does not hide its divider.
        let clock = self.clock.get_visible();
        let weather = self.weather.get_visible();
        let date = self.date.get_visible();
        self.weather_separator
            .set_visible((clock || date) && weather);
        self.status_separator
            .set_visible((clock || date || weather) && self.status.get_visible());
    }

    /// The hints, separated by bars; unchanged hints rebuild nothing, so the
    /// selection can move fast.
    pub fn set_hints(&self, hints: &[Hint]) {
        if *self.shown.borrow() == hints {
            return;
        }
        while let Some(child) = self.hints.first_child() {
            self.hints.remove(&child);
        }
        for (i, hint) in hints.iter().enumerate() {
            if i > 0 {
                let bar = separator();
                bar.add_css_class("hint-bar");
                self.hints.append(&bar);
            }
            let label = gtk::Label::new(Some(hint.label));
            label.add_css_class(if i == 0 { "hint-main" } else { "hint-label" });
            self.hints.append(&label);
            for key in hint.keys {
                let cap = gtk::Label::new(Some(key));
                cap.add_css_class("keycap");
                self.hints.append(&cap);
            }
        }
        *self.shown.borrow_mut() = hints.to_vec();
    }

    /// The texts shown, for `rn footer` and the tests: time, date and
    /// weather (its icon by name), status, hints.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn texts(&self) -> [String; 3] {
        let hints: Vec<String> = self
            .shown
            .borrow()
            .iter()
            .map(|h| format!("{} {}", h.label, h.keys.join("+")))
            .collect();
        let mut time = self.clock.text().to_string();
        if self.date.is_visible() {
            time = format!("{time} {}", self.date.text());
        }
        if self.weather.is_visible() {
            let icon = self.weather_icon_name.borrow();
            time = format!("{time} {icon} {}", self.weather_label.text());
        }
        [time, self.status.text().to_string(), hints.join(" | ")]
    }
}

fn separator() -> gtk::Separator {
    let bar = gtk::Separator::new(gtk::Orientation::Vertical);
    bar.add_css_class("footer-divider");
    bar.set_valign(gtk::Align::Center);
    bar
}

/// Sets the time and the date, if shown, and waits for the next second or
/// minute, whichever the time's format shows.
fn tick(
    clock: gtk::Label,
    format: Rc<RefCell<String>>,
    date: Option<(gtk::Label, Rc<RefCell<String>>)>,
    source: Rc<RefCell<Option<glib::SourceId>>>,
) {
    let Ok(now) = glib::DateTime::now_local() else {
        return;
    };
    let text = format_time(&now, &format.borrow());
    clock.set_visible(!text.is_empty());
    clock.set_text(&text);
    if let Some((label, format)) = &date {
        label.set_text(&date_text(&now, &format.borrow()));
    }
    if text.is_empty() && date.is_none() {
        return;
    }
    let ms_left = 1000 - u64::from((now.microsecond() / 1000).clamp(0, 999) as u32);
    let wait = if shows_seconds(&format.borrow()) {
        ms_left
    } else {
        (59 - now.second().clamp(0, 59) as u64) * 1000 + ms_left
    };
    let next = source.clone();
    let id = glib::timeout_add_local_once(Duration::from_millis(wait + 5), move || {
        next.borrow_mut().take();
        tick(clock, format, date, next);
    });
    *source.borrow_mut() = Some(id);
}

/// `now` in `format`; empty when the format is empty or GLib refuses it.
pub fn format_time(now: &glib::DateTime, format: &str) -> String {
    if format.is_empty() {
        return String::new();
    }
    // `%l` pads single-digit hours with a space.
    now.format(format)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// The footer's date in `format`; ISO when the format is empty or GLib
/// refuses it.
fn date_text(now: &glib::DateTime, format: &str) -> String {
    let text = format_time(now, format);
    if text.is_empty() {
        format_time(now, "%F")
    } else {
        text
    }
}

/// Whether `format` shows seconds, so the clock ticks every second.
fn shows_seconds(format: &str) -> bool {
    let mut codes = format.split('%').skip(1);
    codes.any(|code| {
        code.trim_start_matches(['-', '_', '0', 'E', 'O'])
            .starts_with(['S', 'T', 'r', 'X', 's', 'c'])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_follow_the_format() {
        let at = glib::DateTime::from_local(2026, 12, 11, 22, 59, 7.0).unwrap();
        assert_eq!(format_time(&at, "%H:%M"), "22:59");
        assert_eq!(format_time(&at, "%l:%M %p"), "10:59 PM");
        let morning = glib::DateTime::from_local(2026, 12, 11, 9, 5, 0.0).unwrap();
        assert_eq!(format_time(&morning, "%l:%M %p"), "9:05 AM");
        assert_eq!(format_time(&at, "%a %-d %b %H:%M"), "Fri 11 Dec 22:59");
        assert_eq!(format_time(&at, ""), "");
    }

    #[test]
    fn dates_follow_the_format_and_fall_back_to_iso() {
        let at = glib::DateTime::from_local(2026, 12, 29, 16, 16, 0.0).unwrap();
        assert_eq!(date_text(&at, "%a, %b %-d, %Y"), "Tue, Dec 29, 2026");
        assert_eq!(date_text(&at, "%d. %B %Y."), "29. December 2026.");
        assert_eq!(date_text(&at, ""), "2026-12-29");
    }

    #[test]
    fn the_clock_ticks_each_second_only_when_seconds_show() {
        assert!(!shows_seconds("%H:%M"));
        assert!(!shows_seconds("%a %-d %b %l:%M %p"));
        assert!(shows_seconds("%H:%M:%S"));
        assert!(shows_seconds("%T"));
        assert!(shows_seconds("%-S"));
    }
}
