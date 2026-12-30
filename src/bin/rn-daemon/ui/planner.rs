//! The calendar view's days: the planner's items of the one selected, listed
//! beside the month where there is room.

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
        !self.calendar().root.get_visible()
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
        calendar.root.set_visible(true);
        self.rows.scroller.set_visible(self.list_beside_month());
        self.rows.set(rows, false);
        self.rows.select(None);
    }

    /// The planner changed: a day shown is listed again.
    pub fn planner_changed(&self) {
        let shown = self.window.is_visible() && self.kind() == Kind::Calendar;
        if shown && !self.calendar_answers() {
            self.show_day(self.calendar().date());
        }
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
