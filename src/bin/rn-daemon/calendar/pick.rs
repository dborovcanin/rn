//! Picks the day, the month or the year of the date below the month: a click
//! on it shows the one before and the one after around it, and these or the
//! mouse wheel step through them. The date stays one label, which costs
//! nothing while the days go by.

use super::Move;
use chrono::{Datelike, Months, NaiveDate, TimeDelta};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib, pango};
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// The border and padding of a popover, in the theme.
const AROUND: i32 = 5;
/// At each side of a name in it, in the theme.
const NAME_PADDING: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Day,
    Month,
    Year,
}

/// `format` in pieces, each with the part of the date it is.
fn pieces(format: &str) -> Vec<(Option<Part>, String)> {
    let format = format
        .replace("%F", "%Y-%m-%d")
        .replace("%D", "%m/%d/%y")
        .replace("%x", "%m/%d/%y");
    let mut pieces: Vec<(Option<Part>, String)> = Vec::new();
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        let mut piece = c.to_string();
        let mut part = None;
        if c == '%' {
            for c in chars.by_ref() {
                piece.push(c);
                part = match c {
                    '-' | '_' | '0' | '^' | '#' | 'E' | 'O' => continue,
                    'd' | 'e' => Some(Part::Day),
                    'B' | 'b' | 'h' | 'm' => Some(Part::Month),
                    'Y' | 'y' => Some(Part::Year),
                    _ => None,
                };
                break;
            }
        }
        match pieces.last_mut() {
            Some((None, text)) if part.is_none() => text.push_str(&piece),
            _ => pieces.push((part, piece)),
        }
    }
    pieces
}

/// Where each part of a date in `format` is in `text`, which `write` makes of
/// a format; none if it is not that date.
fn places(
    format: &str,
    text: &str,
    write: impl Fn(&str) -> Option<String>,
) -> Vec<(Part, Range<usize>)> {
    let (mut places, mut whole) = (Vec::new(), String::new());
    for (part, piece) in pieces(format) {
        let start = whole.len();
        whole.push_str(&write(&piece).unwrap_or_default());
        places.extend(part.map(|part| (part, start..whole.len())));
    }
    // As the label has it.
    let before = whole.len() - whole.trim_start().len();
    if whole.trim() != text {
        return Vec::new();
    }
    for (_, place) in &mut places {
        *place = place.start.saturating_sub(before)..place.end - before;
    }
    places
}

/// `date` one `part` later, or earlier, where the month is long enough.
fn next(date: NaiveDate, part: Part, later: bool) -> Option<NaiveDate> {
    let months = match part {
        Part::Day => {
            let day = TimeDelta::days(if later { 1 } else { -1 });
            return date.checked_add_signed(day);
        }
        Part::Month => Months::new(1),
        Part::Year => Months::new(12),
    };
    match later {
        true => date.checked_add_months(months),
        false => date.checked_sub_months(months),
    }
}

/// How the wheel writes a `part`.
fn name(part: Part) -> &'static str {
    match part {
        Part::Day => "%-d",
        Part::Month => "%B",
        Part::Year => "%Y",
    }
}

fn written(date: NaiveDate, format: &str) -> Option<String> {
    let (month, day) = (date.month() as i32, date.day() as i32);
    let date = glib::DateTime::from_utc(date.year(), month, day, 0, 0, 0.0).ok()?;
    date.format(format).ok().map(Into::into)
}

/// The width of the widest text that `format` gives for a `part`, in Pango
/// units.
fn widest(of: &impl IsA<gtk::Widget>, date: NaiveDate, part: Part, format: &str) -> i32 {
    let dates: Vec<_> = match part {
        Part::Day => [8, 28].map(|day| date.with_day(day)).into(),
        Part::Month => (1..=12)
            .map(|month| date.with_day(1)?.with_month(month))
            .collect(),
        Part::Year => vec![Some(date)],
    };
    let texts = dates
        .into_iter()
        .flatten()
        .filter_map(|d| written(d, format));
    texts.map(|text| width(of, &text)).max().unwrap_or(0)
}

fn width(of: &impl IsA<gtk::Widget>, text: &str) -> i32 {
    of.create_pango_layout(Some(text)).size().0
}

/// The one selected between its neighbours, made for the first click.
struct Wheel {
    popover: gtk::Popover,
    column: gtk::Box,
    /// Before, selected, after.
    names: [gtk::Button; 3],
}

pub struct Picker {
    label: gtk::Label,
    date: Rc<Cell<NaiveDate>>,
    format: Box<dyn Fn() -> String>,
    navigate: Rc<dyn Fn(Move)>,
    /// Where the mouse is over the label.
    mouse: Cell<Option<(f64, f64)>>,
    /// The widest that each part of the date gets, for a font and a format.
    widths: RefCell<(u32, String, Vec<i32>)>,
    wheel: OnceCell<Wheel>,
    /// What the wheel is for.
    part: Cell<Part>,
    /// What had the keyboard before the wheel.
    focus: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
}

impl Picker {
    pub fn attach(
        label: &gtk::Label,
        date: Rc<Cell<NaiveDate>>,
        format: impl Fn() -> String + 'static,
        navigate: Rc<dyn Fn(Move)>,
    ) {
        let this = Rc::new(Self {
            label: label.clone(),
            date,
            format: Box::new(format),
            navigate,
            mouse: Cell::new(None),
            widths: RefCell::default(),
            wheel: OnceCell::new(),
            part: Cell::new(Part::Day),
            focus: RefCell::new(None),
        });
        label.set_tooltip_text(Some("Click or scroll to change the day, month or year"));
        let motion = gtk::EventControllerMotion::new();
        let me = this.clone();
        motion.connect_motion(move |_, x, y| {
            me.mouse.set(Some((x, y)));
            me.mark();
        });
        let me = this.clone();
        motion.connect_leave(move |_| {
            me.mouse.set(None);
            me.mark();
        });
        label.add_controller(motion);
        let me = this.clone();
        label.connect_label_notify(move |_| me.mark());
        let me = this.clone();
        label.connect_map(move |_| me.mark());

        let click = gtk::GestureClick::new();
        let me = this.clone();
        click.connect_pressed(move |_, _, x, y| {
            if let Some((part, _)) = me.part_at(x, y) {
                me.open(part);
            }
        });
        label.add_controller(click);

        let scroll = scroll();
        scroll.connect_scroll(move |_, _, by| {
            let Some((part, _)) = this.mouse.get().and_then(|(x, y)| this.part_at(x, y)) else {
                return glib::Propagation::Proceed;
            };
            this.step(part, by > 0.0);
            glib::Propagation::Stop
        });
        label.add_controller(scroll);
    }

    fn step(&self, part: Part, later: bool) {
        if let Some(date) = next(self.date.get(), part, later) {
            (self.navigate)(Move::To(date));
        }
    }

    /// Where the parts of the date are in the label.
    fn places(&self) -> Vec<(Part, Range<usize>)> {
        let date = self.date.get();
        let write = |format: &str| written(date, format);
        places(&(self.format)(), &self.label.text(), write)
    }

    /// The part of the date there, and its place.
    fn part_at(&self, x: f64, y: f64) -> Option<(Part, Range<usize>)> {
        let (left, top) = self.label.layout_offsets();
        let units = |at: f64, from: i32| (at as i32 - from) * pango::SCALE;
        let layout = self.label.layout();
        let (inside, at, _) = layout.xy_to_index(units(x, left), units(y, top));
        self.places().into_iter().find(|(_, place)| {
            // The room after a short name is its own.
            let after = self.label.text()[place.end..].starts_with(' ');
            let end = place.end + usize::from(after);
            inside && (place.start..end).contains(&(at as usize))
        })
    }

    /// The widest that each part of the date gets, in Pango units.
    fn widths(&self) -> Vec<i32> {
        let (font, format) = (self.label.pango_context().serial(), (self.format)());
        let mut known = self.widths.borrow_mut();
        if (known.0, &known.1) != (font, &format) {
            let parts = pieces(&format).into_iter();
            let widths = parts.filter_map(|(part, piece)| {
                Some(widest(&self.label, self.date.get(), part?, &piece))
            });
            *known = (font, format, widths.collect());
        }
        known.2.clone()
    }

    /// Underlines the part under the mouse. Each part has room for the widest
    /// it gets, so that the others stay in place as it changes.
    fn mark(&self) {
        let part = self.mouse.get().and_then(|(x, y)| self.part_at(x, y));
        let (text, attributes) = (self.label.text(), pango::AttrList::new());
        let add = |mut attribute: pango::AttrInt, place: Range<usize>| {
            attribute.set_start_index(place.start as u32);
            attribute.set_end_index(place.end as u32);
            attributes.insert(attribute);
        };
        if let Some((_, place)) = &part {
            let line = pango::AttrInt::new_underline(pango::Underline::Single);
            add(line, place.clone());
        }
        for ((_, place), widest) in self.places().into_iter().zip(self.widths()) {
            let room = widest - width(&self.label, &text[place.clone()]);
            if let Some(next) = text[place.end..].chars().next().filter(|_| room > 0) {
                let next = place.end..place.end + next.len_utf8();
                add(pango::AttrInt::new_letter_spacing(room), next);
            }
        }
        self.label.set_attributes(Some(&attributes));
        self.label
            .set_cursor_from_name(part.is_some().then_some("pointer"));
    }

    fn open(self: &Rc<Self>, part: Part) {
        let wheel = self.wheel.get_or_init(|| self.new_wheel());
        self.part.set(part);
        let widest = widest(&wheel.names[1], self.date.get(), part, name(part));
        let around = 2 * NAME_PADDING;
        wheel
            .column
            .set_width_request(widest / pango::SCALE + 1 + around);
        self.turn(wheel);
        let focus = self.label.root().and_then(|root| root.focus());
        self.focus.replace(focus.map(|focus| focus.downgrade()));
        wheel.popover.popup();
        wheel.names[1].grab_focus();
    }

    /// Shows what is selected now, over its place in the date.
    fn turn(&self, wheel: &Wheel) {
        let (date, part) = (self.date.get(), self.part.get());
        let dates = [next(date, part, false), Some(date), next(date, part, true)];
        for (button, date) in wheel.names.iter().zip(dates) {
            let name = date.and_then(|date| written(date, name(part)));
            button.set_sensitive(name.is_some());
            button.set_label(&name.unwrap_or_default());
        }
        let places = self.places().into_iter().zip(self.widths());
        let Some(((_, place), widest)) = places.into_iter().find(|((p, _), _)| *p == part) else {
            return wheel.popover.popdown();
        };
        let layout = self.label.layout();
        let (left, top) = self.label.layout_offsets();
        let from = layout.index_to_pos(place.start as i32);
        let middle = top + (from.y() + from.height() / 2) / pango::SCALE;
        // Its lower edge goes there, so that the one selected is over the
        // date. The popover itself has no height before it is shown.
        let names = wheel.names.iter();
        let names = names.map(|name| name.measure(gtk::Orientation::Vertical, -1).1);
        let height = names.sum::<i32>() + 2 * AROUND;
        let rect = gdk::Rectangle::new(
            left + from.x() / pango::SCALE,
            middle + height / 2,
            widest / pango::SCALE,
            1,
        );
        wheel.popover.set_pointing_to(Some(&rect));
    }

    fn step_wheel(&self, later: bool) {
        self.step(self.part.get(), later);
        if let Some(wheel) = self.wheel.get() {
            self.turn(wheel);
        }
    }

    /// Closes the wheel, and what is typed goes to the field.
    fn type_on(&self, keys: &gtk::EventControllerKey) {
        let field = self.focus.take().and_then(|field| field.upgrade());
        if let Some(wheel) = self.wheel.get() {
            wheel.popover.popdown();
        }
        if let Some(field) = field {
            field.grab_focus();
            keys.forward(&field);
        }
    }

    fn new_wheel(self: &Rc<Self>) -> Wheel {
        let names = std::array::from_fn(|_| gtk::Button::new());
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for name in &names {
            column.append(name);
        }
        names[1].add_css_class("selected");
        let popover = gtk::Popover::builder()
            .child(&column)
            .has_arrow(false)
            .position(gtk::PositionType::Top)
            .build();
        popover.add_css_class("date-wheel");
        popover.set_parent(&self.label);
        for (name, later) in [(&names[0], false), (&names[2], true)] {
            name.set_focusable(false);
            let me = Rc::downgrade(self);
            name.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.step_wheel(later);
                }
            });
        }
        let shown = popover.downgrade();
        names[1].connect_clicked(move |_| {
            if let Some(popover) = shown.upgrade() {
                popover.popdown();
            }
        });
        let scroll = scroll();
        let me = Rc::downgrade(self);
        scroll.connect_scroll(move |_, _, by| {
            if let Some(me) = me.upgrade() {
                me.step_wheel(by > 0.0);
            }
            glib::Propagation::Stop
        });
        column.add_controller(scroll);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = Rc::downgrade(self);
        keys.connect_key_pressed(move |keys, key, _, _| {
            let Some(me) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let typed = key.to_unicode().filter(|c| !c.is_control() && *c != ' ');
            match key {
                gdk::Key::Up | gdk::Key::Down => me.step_wheel(key == gdk::Key::Down),
                _ if typed.is_some() => me.type_on(keys),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        column.add_controller(keys);
        let shown = popover.downgrade();
        self.label.connect_destroy(move |_| {
            if let Some(popover) = shown.upgrade() {
                popover.unparent();
            }
        });
        let me = Rc::downgrade(self);
        popover.connect_closed(move |_| {
            let focus = me.upgrade().and_then(|me| me.focus.take()?.upgrade());
            if let Some(focus) = focus {
                focus.grab_focus();
            }
        });
        Wheel {
            popover,
            column,
            names,
        }
    }
}

fn scroll() -> gtk::EventControllerScroll {
    use gtk::EventControllerScrollFlags as Flags;
    gtk::EventControllerScroll::new(Flags::VERTICAL | Flags::DISCRETE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    fn found(format: &str, text: &str) -> Vec<String> {
        let date = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let write = |format: &str| {
            let mut text = String::new();
            write!(text, "{}", date.format(format)).ok().map(|()| text)
        };
        let places = places(format, text, write).into_iter();
        places
            .map(|(part, place)| format!("{part:?} {}", &text[place]))
            .collect()
    }

    #[test]
    fn the_parts_of_a_date_are_found_as_it_is_written() {
        let expected = ["Day 31", "Month December", "Year 2026"];
        assert_eq!(found("%-d. %B %Y.", "31. December 2026."), expected);
        let expected = ["Month Dec", "Day 31", "Year 2026"];
        assert_eq!(found("%a, %b %-d, %Y", "Thu, Dec 31, 2026"), expected);
        let expected = ["Year 2026", "Month 12", "Day 31"];
        assert_eq!(found("%F", "2026-12-31"), expected);
        assert_eq!(found(" %e%%", "31%"), ["Day 31"]);
        // Other text than the date.
        assert!(found("%F", "every monday").is_empty() && found("", "").is_empty());
        assert!(found("%", "x").is_empty());
    }

    #[test]
    fn the_day_goes_back_where_the_month_is_shorter() {
        let date = |text: &str| text.parse::<NaiveDate>().unwrap();
        for (from, part, later, to) in [
            ("2026-12-31", Part::Day, true, "2027-01-01"),
            ("2026-12-31", Part::Month, false, "2026-11-30"),
            ("2026-12-31", Part::Month, true, "2027-01-31"),
            ("2028-02-29", Part::Year, false, "2027-02-28"),
        ] {
            assert_eq!(next(date(from), part, later), Some(date(to)), "{from}");
        }
        assert_eq!(next(NaiveDate::MAX, Part::Year, true), None);
    }
}
