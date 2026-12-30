//! The calendar view's days: the planner's items of the one selected, listed
//! beside the month or, in a narrow window, in its place.

use super::*;
use chrono::NaiveDate;
use rn::calendar::GRID_DAYS;
use rn::planner::Item;

/// The least width, at the default text size, with room for both.
const BESIDE_FROM: f32 = 640.0;

impl Launcher {
    fn list_beside_month(&self) -> bool {
        let (width, _) = self.window_size.get();
        width as f32 / self.text_scale.get() >= BESIDE_FROM
    }

    pub(super) fn fit_calendar(&self, calendar: &Calendar) {
        let (size, scale) = (self.window_size.get(), self.text_scale.get());
        calendar.fit_window(size, scale, self.list_beside_month());
    }

    /// Whether the calendar view answers a query, with rows of their own.
    pub(super) fn calendar_answers(&self) -> bool {
        !self.calendar().root.get_visible() && !self.in_day.get()
    }

    /// Shows `day` in the month, and its items.
    pub(super) fn show_day(&self, day: NaiveDate) {
        let calendar = self.calendar();
        let first = calendar::grid(day)[0];
        let planned = self.reminders.get().map(|reminders| {
            reminders.read(|planner| {
                let rows: Vec<Row> = planner.on(day).iter().map(|i| item_row(i, day)).collect();
                (rows, planner.marks(first))
            })
        });
        let (rows, marks) = match planned {
            Some(Ok(planned)) => {
                self.rows.set_empty_text("Nothing planned");
                planned
            }
            Some(Err(error)) => {
                self.rows.set_empty_text(&format!("No planner: {error}"));
                (Vec::new(), [false; GRID_DAYS])
            }
            None => (Vec::new(), [false; GRID_DAYS]),
        };
        calendar.show(day, marks);
        let (beside, in_day) = (self.list_beside_month(), self.in_day.get());
        calendar.root.set_visible(beside || !in_day);
        self.rows.scroller.set_visible(beside || in_day);
        self.rows.set(rows, in_day);
        if !in_day {
            self.rows.select(None);
        }
    }

    /// The planner changed: a day shown is listed again.
    pub fn planner_changed(&self) {
        let shown = self.window.is_visible() && self.kind() == Kind::Calendar;
        if shown && !self.calendar_answers() {
            self.show_day(self.calendar().date());
            self.show_hints();
        }
    }

    /// Moves from the month into the list of the day selected, to row `i`.
    pub(super) fn enter_day(&self, i: usize) {
        let day = self.calendar().date();
        if self.rows.len() == 0 {
            self.footer.set_status("Nothing planned on this day");
            return;
        }
        self.set_query("");
        self.calendar_day.set(day);
        self.in_day.set(true);
        self.show_day(day);
        self.rows.select(Some(i));
        self.update_calendar_date_text(true);
        self.show_hints();
    }

    /// Back from a day's list to the month.
    fn leave_day(&self) {
        self.in_day.set(false);
        self.show_day(self.calendar().date());
        self.update_calendar_date_text(true);
        self.show_hints();
    }

    /// Return in the month: opens the day, once the text names one.
    fn open_selected_day(&self) {
        if self.names_day() {
            self.enter_day(0);
        }
    }

    /// Whether the field is empty or has a date.
    fn names_day(&self) -> bool {
        let text = self.entry.text();
        let format = self.footer.date_format();
        let result = calendar::evaluate(&text, chrono::Local::now(), &format);
        matches!(result, Some(calendar::ResultView::Date(_)))
    }

    /// A click on the month or its buttons.
    pub(super) fn click_calendar(&self, direction: CalendarMove) {
        let calendar = self.calendar();
        if matches!(direction, CalendarMove::Pick(_))
            && calendar.destination(direction) == Some(calendar.date())
        {
            return self.enter_day(0);
        }
        self.in_day.set(false);
        self.move_calendar(direction);
    }

    pub(super) fn calendar_key(self: &Rc<Self>, key: gdk::Key, ctrl: bool, shift: bool) -> bool {
        if self.calendar_answers() {
            if ctrl && key == gdk::Key::Home {
                self.move_calendar(CalendarMove::Today);
                return true;
            }
            return false;
        }
        let up = key == gdk::Key::Up || ctrl && matches!(key, gdk::Key::k | gdk::Key::p);
        let down = key == gdk::Key::Down || ctrl && matches!(key, gdk::Key::j | gdk::Key::n);
        let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
        if self.in_day.get() {
            if key == gdk::Key::BackSpace {
                self.leave_day();
                return true;
            }
            // The list's own, as in every view.
            if (up || down || enter) && self.rows.len() > 0 {
                return false;
            }
            if up || down {
                self.in_day.set(false);
            }
        }
        let month_step = if shift { 12 } else { 1 };
        let empty = self.entry.text().is_empty();
        let direction = match key {
            _ if up => CalendarMove::Days(-7),
            _ if down => CalendarMove::Days(7),
            gdk::Key::Page_Up => CalendarMove::Months(-month_step),
            gdk::Key::Page_Down => CalendarMove::Months(month_step),
            gdk::Key::Home if ctrl => CalendarMove::Today,
            gdk::Key::Left if empty && !shift => CalendarMove::Days(-1),
            gdk::Key::Right if empty && !shift => CalendarMove::Days(1),
            _ if enter => {
                self.open_selected_day();
                return true;
            }
            gdk::Key::c | gdk::Key::C
                if ctrl && !shift && self.entry.selection_bounds().is_none() =>
            {
                if self.names_day() {
                    let date = self.calendar().date().to_string();
                    self.copy_and_hide(CopyRequest::Text(date));
                }
                return true;
            }
            _ => return false,
        };
        self.move_calendar(direction);
        true
    }

    pub(super) fn calendar_hints(&self) -> Vec<Hint> {
        let mut hints = Vec::new();
        if self.in_day.get() {
            hints.push(hint("Month", &["⌫"]));
        } else if self.rows.len() > 0 {
            hints.push(hint("Open day", &["↵"]));
        }
        hints.push(hint("Copy date", &["Ctrl", "C"]));
        hints
    }
}

/// `item` as listed on `day`.
fn item_row(item: &Item, day: NaiveDate) -> Row {
    let done = item.is_done(day);
    let repeat = item.repeat.map(|repeat| repeat.to_string());
    let details = item.details.lines().map(str::trim).find(|l| !l.is_empty());
    let about: Vec<&str> = repeat.as_deref().into_iter().chain(details).collect();
    Row {
        title: item.title.clone(),
        subtitle: about.join(" · "),
        icon: Icon::Name(
            match (done, item.time) {
                (true, _) => "object-select-symbolic",
                (false, Some(_)) => "alarm-symbolic",
                (false, None) => "text-x-generic-symbolic",
            }
            .into(),
        ),
        accessory: item
            .time
            .map(|time| time.format("%H:%M").to_string())
            .unwrap_or_default(),
        action: Action::Item { id: item.id, done },
        card: None,
    }
}
