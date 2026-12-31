//! Picks the day, the month or the year of the date below the month: a click
//! on it lists them, the mouse wheel over it steps through them. The date
//! stays one label, which costs nothing while the days go by.

use super::Move;
use chrono::{Datelike, NaiveDate};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib, pango};
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// So many years before and after the one selected are listed.
const YEARS: i32 = 50;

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

/// `date` with another day, month or year, where the month is long enough.
fn with(date: NaiveDate, part: Part, value: i32) -> Option<NaiveDate> {
    let (mut year, mut month, mut day) = (date.year(), date.month(), date.day());
    match part {
        Part::Day => day = value as u32,
        Part::Month => month = value as u32,
        Part::Year => year = value,
    }
    let last = (28..=day.max(28)).rev();
    let day = last.map(|last| last.min(day));
    day.filter_map(|day| NaiveDate::from_ymd_opt(year, month, day))
        .next()
}

fn written(date: NaiveDate, format: &str) -> Option<String> {
    let (month, day) = (date.month() as i32, date.day() as i32);
    let date = glib::DateTime::from_utc(date.year(), month, day, 0, 0, 0.0).ok()?;
    date.format(format).ok().map(Into::into)
}

/// The list, made for the first click.
struct List {
    popover: gtk::Popover,
    names: gtk::StringList,
    view: gtk::ListView,
}

pub struct Picker {
    label: gtk::Label,
    date: Rc<Cell<NaiveDate>>,
    format: Box<dyn Fn() -> String>,
    navigate: Rc<dyn Fn(Move)>,
    /// Where the mouse is over the label.
    mouse: Cell<Option<(f64, f64)>>,
    list: OnceCell<List>,
    /// What is listed, and the value of the first one.
    listed: Cell<(Part, i32)>,
    /// What had the keyboard before the list.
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
            list: OnceCell::new(),
            listed: Cell::new((Part::Day, 1)),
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

        let click = gtk::GestureClick::new();
        let me = this.clone();
        click.connect_pressed(move |_, _, x, y| {
            if let Some((part, place)) = me.part_at(x, y) {
                me.open(part, &place);
            }
        });
        label.add_controller(click);

        let flags =
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE;
        let scroll = gtk::EventControllerScroll::new(flags);
        scroll.connect_scroll(move |_, _, by| {
            let Some((part, _)) = this.mouse.get().and_then(|(x, y)| this.part_at(x, y)) else {
                return glib::Propagation::Proceed;
            };
            let by = by.signum() as i32;
            (this.navigate)(match part {
                Part::Day => Move::Days(by.into()),
                Part::Month => Move::Months(by),
                Part::Year => Move::Months(12 * by),
            });
            this.mark();
            glib::Propagation::Stop
        });
        label.add_controller(scroll);
    }

    /// The part of the date there, and its place.
    fn part_at(&self, x: f64, y: f64) -> Option<(Part, Range<usize>)> {
        let (left, top) = self.label.layout_offsets();
        let units = |at: f64, from: i32| (at as i32 - from) * pango::SCALE;
        let layout = self.label.layout();
        let (inside, at, _) = layout.xy_to_index(units(x, left), units(y, top));
        let date = self.date.get();
        let write = |format: &str| written(date, format);
        places(&(self.format)(), &self.label.text(), write)
            .into_iter()
            .find(|(_, place)| inside && place.contains(&(at as usize)))
    }

    /// Underlines the part under the mouse.
    fn mark(&self) {
        let part = self.mouse.get().and_then(|(x, y)| self.part_at(x, y));
        let attributes = part.as_ref().map(|(_, place)| {
            let mut line = pango::AttrInt::new_underline(pango::Underline::Single);
            line.set_start_index(place.start as u32);
            line.set_end_index(place.end as u32);
            let attributes = pango::AttrList::new();
            attributes.insert(line);
            attributes
        });
        self.label.set_attributes(attributes.as_ref());
        self.label
            .set_cursor_from_name(part.is_some().then_some("pointer"));
    }

    fn open(self: &Rc<Self>, part: Part, place: &Range<usize>) {
        let date = self.date.get();
        let (first, last, now) = match part {
            Part::Day => {
                let last = (28..=31).rev().find(|day| date.with_day(*day).is_some());
                (1, last.unwrap_or(28) as i32, date.day() as i32)
            }
            Part::Month => (1, 12, date.month() as i32),
            Part::Year => (date.year() - YEARS, date.year() + YEARS, date.year()),
        };
        let name = |value: i32| match part {
            Part::Month => with(date, part, value)
                .and_then(|date| written(date, "%B"))
                .unwrap_or_default(),
            _ => value.to_string(),
        };
        let names: Vec<String> = (first..=last).map(name).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let list = self.list.get_or_init(|| self.new_list());
        self.listed.set((part, first));
        list.names.splice(0, list.names.n_items(), &names);

        let layout = self.label.layout();
        let (left, top) = self.label.layout_offsets();
        let [from, to] = [place.start, place.end].map(|at| layout.index_to_pos(at as i32));
        let rect = gdk::Rectangle::new(
            left + from.x() / pango::SCALE,
            top + from.y() / pango::SCALE,
            (to.x() - from.x()) / pango::SCALE,
            from.height() / pango::SCALE,
        );
        list.popover.set_pointing_to(Some(&rect));
        let focus = self.label.root().and_then(|root| root.focus());
        self.focus.replace(focus.map(|focus| focus.downgrade()));
        list.popover.popup();
        let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
        list.view.scroll_to((now - first) as u32, flags, None);
    }

    fn new_list(self: &Rc<Self>) -> List {
        let names = gtk::StringList::new(&[]);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            item.set_child(Some(&gtk::Label::new(None)));
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let name = item.item().and_downcast::<gtk::StringObject>();
            let label = item.child().and_downcast::<gtk::Label>();
            if let (Some(name), Some(label)) = (name, label) {
                label.set_text(&name.string());
            }
        });
        let selection = gtk::SingleSelection::new(Some(names.clone()));
        let view = gtk::ListView::new(Some(selection), Some(factory));
        view.set_single_click_activate(true);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(300)
            .child(&view)
            .build();
        let popover = gtk::Popover::builder()
            .child(&scroller)
            .has_arrow(false)
            .position(gtk::PositionType::Top)
            .build();
        popover.add_css_class("date-list");
        popover.set_parent(&self.label);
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
        let me = Rc::downgrade(self);
        view.connect_activate(move |_, at| {
            let Some(me) = me.upgrade() else { return };
            let (part, first) = me.listed.get();
            if let Some(list) = me.list.get() {
                list.popover.popdown();
            }
            if let Some(date) = with(me.date.get(), part, first + at as i32) {
                (me.navigate)(Move::To(date));
            }
        });
        List {
            popover,
            names,
            view,
        }
    }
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
        for (from, part, value, to) in [
            ("2026-12-31", Part::Month, 2, "2026-02-28"),
            ("2026-12-31", Part::Month, 11, "2026-11-30"),
            ("2028-02-29", Part::Year, 2027, "2027-02-28"),
            ("2026-12-31", Part::Day, 1, "2026-12-01"),
        ] {
            assert_eq!(with(date(from), part, value), Some(date(to)), "{from}");
        }
    }
}
