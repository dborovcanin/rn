//! The calendar view's days: the planner's items of the one selected, listed
//! beside the month or, in a narrow window, in its place.

use super::*;
use crate::details::Edited;
use crate::item_search::{ItemQuery, ItemsFound};
use chrono::{DateTime, Local, NaiveDate};
use rn::calendar::{GRID_DAYS, ResultView};
use rn::planner::{Draft, Item, Listed, Place, Planner, all, to_do, when};

/// The least width, at the default text size, with room for both.
const BESIDE_FROM: f32 = 640.0;
/// Lines about an item below its title.
const ABOUT_LINES: usize = 2;

/// What the calendar's field says.
enum Typed {
    Answers(Vec<calendar::Answer>),
    /// To look up in every item.
    Search(String),
    Day(NaiveDate),
    /// An item, which may still be without its title.
    Item(Draft),
    InvalidTime,
    Unknown,
}

impl Launcher {
    /// `None` while the field is empty, unless it searches. What the calendar
    /// answers is no item, but for a time alone, after which a title can follow.
    fn typed(&self) -> Option<Typed> {
        let (text, now) = (self.entry.text(), Local::now());
        if self.searching.get() {
            return Some(Typed::Search(text.trim().into()));
        }
        if text.trim().is_empty() {
            return None;
        }
        let format = self.footer.date_format();
        if !calendar::is_time(&text) {
            match calendar::evaluate(&text, now, &format) {
                Some(ResultView::Rows(answers)) => return Some(Typed::Answers(answers)),
                Some(ResultView::Date(day)) => return Some(Typed::Day(day)),
                Some(ResultView::InvalidTime) => return Some(Typed::InvalidTime),
                None => {}
            }
        }
        let draft = rn::planner::parse(&text, self.calendar_day.get(), now, &format);
        let has_when = |d: &Draft| d.day_named || d.time.is_some() || d.repeat.is_some();
        Some(match draft {
            Some(draft) if has_when(&draft) || draft.is_complete() => Typed::Item(draft),
            _ => Typed::Unknown,
        })
    }

    pub(super) fn set_searching(&self, searching: bool) {
        if self.searching.replace(searching) != searching {
            self.update_calendar_placeholder();
        }
    }

    /// Whether the calendar's field says to search, with a `/` before the rest.
    pub(super) fn slash_typed(&self) -> bool {
        let calendar = self.kind() == Kind::Calendar && !self.searching.get();
        calendar && self.entry.text().starts_with('/')
    }

    /// Searches for what follows the `/`, which goes, or for what is typed
    /// while a day's list has the keys.
    pub(super) fn take_search(&self) {
        if self.in_day.get() && !self.entry.text().is_empty() && !self.slash_typed() {
            self.in_day.set(false);
            self.set_searching(true);
        } else if self.slash_typed() {
            let query = self.entry.text()[1..].to_string();
            self.in_day.set(false);
            self.set_searching(true);
            self.set_query(&query);
            self.entry.set_position(-1);
        }
    }

    /// Back from the search to the month.
    pub(super) fn end_search(&self) {
        self.set_searching(false);
        self.set_query("");
        self.refresh();
    }

    /// When the reminder typed is due first.
    pub(super) fn typed_time(&self) -> Option<DateTime<Local>> {
        match self.typed()? {
            Typed::Item(draft) => {
                let local = draft.day.and_time(draft.time?);
                local.and_local_timezone(Local).earliest()
            }
            _ => None,
        }
    }

    /// How what is typed repeats, where there is no room for its row. The
    /// month has its first day.
    pub(super) fn typed_repeat_hidden(&self) -> Option<String> {
        match self.typed()? {
            Typed::Item(draft) if !self.list_beside_month() => Some(draft.repeat?.to_string()),
            _ => None,
        }
    }

    /// Follows the field: shows its day, or its answers in place of the month.
    pub(super) fn update_calendar(&self) {
        let typed = self.typed();
        if typed.is_some() {
            self.close_details();
            self.in_day.set(false);
        }
        let day = match typed {
            Some(Typed::Answers(answers)) => {
                self.calendar().root.set_visible(false);
                self.rows.scroller.set_visible(true);
                self.rows.set_headings(Headings::None);
                self.footer.set_status("");
                let rows = answers.into_iter().map(calendar_row).collect();
                return self.rows.set(rows, false);
            }
            Some(Typed::Search(query)) => return self.list_found(&query, None),
            None => self.calendar_day.get(),
            Some(Typed::Day(day)) => day,
            Some(Typed::Item(ref draft)) => draft.day,
            Some(Typed::InvalidTime | Typed::Unknown) => self.calendar().date(),
        };
        self.show_day(day, false);
        self.update_calendar_date_text(!matches!(typed, Some(Typed::Unknown)));
        if matches!(typed, Some(Typed::InvalidTime)) {
            self.footer
                .set_status("Ambiguous or nonexistent time in source zone");
        }
        self.update_calendar_clock();
    }

    /// Lists every item that `query` finds in place of the month, with item
    /// `id` selected, or the first.
    fn list_found(&self, query: &str, id: Option<i64>) {
        self.calendar().root.set_visible(false);
        self.rows.scroller.set_visible(true);
        self.rows.set_headings(Headings::None);
        self.footer.set_status("");
        if self.find_items(query, id.is_some(), id) {
            return;
        }
        let now = clipboard::now();
        let all = self.reminders.get().map(|reminders| {
            reminders.read(|planner| {
                let all = all(planner.items(), now);
                all.iter().map(Listed::place).collect()
            })
        });
        match all {
            Some(Err(error)) => {
                self.rows.set_empty_text(&format!("No planner: {error}"));
                self.rows.set(Vec::new(), false);
            }
            all => {
                let places = all.and_then(Result::ok).unwrap_or_default();
                self.list_places(places, query, now, id);
            }
        }
    }

    /// Has what `query` finds listed soon, by `items_found`. The rows of the
    /// last query stay until then, and a key for the first row waits. Not for
    /// a blank query or without a planner, of which there is nothing to find.
    fn find_items(&self, query: &str, keep: bool, id: Option<i64>) -> bool {
        let items = self.with_planner(Planner::snapshot);
        let Some(items) = items.filter(|_| !query.trim().is_empty()) else {
            return false;
        };
        if !keep {
            self.await_rows();
        }
        self.files_pending.set(true);
        self.loader.set_loading(true);
        self.settled.set(false);
        let query = ItemQuery {
            generation: self.next_generation(),
            text: query.into(),
            now: clipboard::now(),
            open: self.kind() == Kind::Reminders,
            keep,
            id,
        };
        self.items.request(query, items);
        true
    }

    /// Lists what the newest query found, unless something else is shown.
    pub(super) fn items_found(&self, found: ItemsFound) {
        let ItemsFound { query, places } = found;
        if query.generation != self.generation.get() {
            return;
        }
        self.files_pending.set(false);
        self.loader.set_loading(false);
        self.settled.set(true);
        self.rows_stale.set(false);
        let failed = places.as_ref().err().cloned();
        let (places, overdue) = places.unwrap_or_default();
        match self.kind() {
            Kind::Reminders => {
                self.list_agenda(Some(Ok((places, overdue))), query.keep, query.now);
            }
            Kind::Calendar if self.calendar_answers() => {
                self.list_places(places, &query.text, query.now, query.id);
            }
            _ => return self.first_pick.set(None),
        }
        if let Some(error) = failed {
            let error = format!("Cannot search: {error}");
            self.rows.set_empty_text(&error);
            self.footer.set_status(&error);
        }
        self.show_hints();
        self.run_first_pick();
        self.first_pick.set(None);
    }

    /// Lists the items at `places`, with item `id` selected, or the first.
    fn list_places(&self, places: Vec<Place>, query: &str, now: i64, id: Option<i64>) {
        let at = places.iter().position(|place| Some(place.id) == id);
        self.rows.set_empty_text("Nothing found");
        let more = self.rows_at(places, query, now);
        self.rows.set_long(Vec::new(), more, id.is_some());
        if let Some(at) = at {
            self.rows.select(Some(at));
        }
    }

    /// Selects another day; an item being typed moves there.
    pub(super) fn move_calendar(&self, direction: CalendarMove) {
        let Some(day) = self.calendar().destination(direction) else {
            return;
        };
        self.calendar_day.set(day);
        if self.searching.get() {
            return self.end_search();
        }
        match self.typed() {
            Some(Typed::Item(draft)) => {
                if draft.day_named || draft.repeat.is_some() {
                    self.set_query(&Draft { day, ..draft }.line());
                    self.entry.set_position(-1);
                }
            }
            _ => self.set_query(""),
        }
        self.update_calendar();
        self.show_hints();
    }

    /// The rows for the items at `places`, which `query` found, each made when
    /// it is asked for.
    fn rows_at(&self, places: Vec<Place>, query: &str, now: i64) -> More {
        let (me, query, mut places) = (self.me.clone(), query.to_string(), places.into_iter());
        Box::new(move |count| {
            let next = places.by_ref().take(count);
            let Some(this) = me.upgrade() else {
                return Vec::new();
            };
            let rows = this.reminders.get().map(|reminders| {
                reminders.read(|planner| {
                    let listed = next.filter_map(|place| planner.listed(place));
                    let about = |l: &Listed| l.about(planner.texts(), &query, now, ABOUT_LINES);
                    let row = |l: Listed| this.item_row(l.item, l.day, about(&l));
                    listed.map(row).collect()
                })
            });
            rows.and_then(Result::ok).unwrap_or_default()
        })
    }

    /// `item` as listed on `day`, with what there is `about` it after when it
    /// was edited.
    fn item_row(&self, item: &Item, day: NaiveDate, about: String) -> Row {
        let done = item.is_done(day);
        let date = |day| self.written_date(day);
        let edited = DateTime::from_timestamp(item.edited_at, 0).map(|at| {
            let at = at.with_timezone(&Local);
            match at.date_naive() == calendar::today() {
                true => format!("edited {}", at.format("%H:%M")),
                false => format!("edited {}", date(at.date_naive())),
            }
        });
        let about = Some(about).filter(|about| !about.is_empty());
        let about: Vec<String> = edited.into_iter().chain(about).collect();
        Row {
            title: item.title.clone(),
            subtitle: about.join(" · "),
            icon: Icon::Name(item_icon(done, item.time.is_some()).into()),
            accessory: item.when_with(day, date),
            action: Action::Item {
                id: item.id,
                day,
                done,
            },
            card: None,
        }
    }

    /// The row for what is typed, above the items of the day. There is always
    /// one but for a date alone, so that these stay in place while it changes.
    fn typed_row(&self, typed: &Typed) -> Row {
        let text = self.entry.text().trim().to_string();
        let mut row = Row {
            title: text,
            subtitle: "Not a date".into(),
            icon: Icon::Name("x-office-calendar-symbolic".into()),
            accessory: String::new(),
            action: Action::Typed,
            card: None,
        };
        match typed {
            Typed::Item(draft) => {
                row.icon = Icon::Name(item_icon(false, draft.time.is_some()).into());
                if draft.is_complete() {
                    (row.title, row.subtitle) = (draft.title.clone(), describe(draft));
                    row.accessory = "Add".into();
                } else {
                    (row.title, row.subtitle) =
                        (when(draft.day, draft.time), "Type what it is".into());
                }
            }
            Typed::InvalidTime => row.subtitle = "Ambiguous or nonexistent time".into(),
            Typed::Answers(_) | Typed::Search(_) | Typed::Day(_) | Typed::Unknown => {}
        }
        row
    }

    /// The item typed in `rem:`. It needs a time, or a day and a title: other
    /// text is looked up.
    fn typed_in_agenda(&self) -> Option<Draft> {
        let (text, format) = (self.entry.text(), self.footer.date_format());
        let draft = rn::planner::parse(&text, calendar::today(), Local::now(), &format)?;
        let planned = draft.day_named || draft.repeat.is_some();
        (draft.time.is_some() || planned && draft.is_complete()).then_some(draft)
    }

    /// Lists what is still to do and found by the text typed. First comes the
    /// item it says, if it has a time or nothing is found.
    pub(super) fn show_agenda(&self, keep_selection: bool) {
        let query = self.entry.text();
        if self.find_items(&query, keep_selection, None) {
            return;
        }
        let now = clipboard::now();
        let listed = self.reminders.get().map(|reminders| {
            reminders.read(|planner| {
                let listed = to_do(planner.items(), now);
                let overdue = listed.iter().filter(|l| l.overdue).count();
                (listed.iter().map(Listed::place).collect(), overdue)
            })
        });
        self.list_agenda(listed, keep_selection, now);
    }

    /// Lists the items at these places, the first so many of them overdue.
    fn list_agenda(
        &self,
        listed: Option<Result<(Vec<Place>, usize), String>>,
        keep_selection: bool,
        now: i64,
    ) {
        // Of a repeat each day is on its own: tomorrow's is not the one that
        // was selected.
        let item_at = |i| match self.rows.action(i) {
            Some(Action::Item { id, day, .. }) => Some((id, day)),
            _ => None,
        };
        let selected = self.rows.selected().filter(|_| keep_selection);
        let item = selected.and_then(item_at);
        let text = self.entry.text();
        let (places, overdue) = match listed {
            Some(Err(error)) => {
                self.rows.set_empty_text(&format!("No planner: {error}"));
                (Vec::new(), 0)
            }
            listed => {
                let none = if text.is_empty() {
                    "Nothing planned"
                } else {
                    "Nothing found"
                };
                self.rows.set_empty_text(none);
                listed.and_then(Result::ok).unwrap_or_default()
            }
        };
        let typed = self.typed_in_agenda();
        let typed = typed.filter(|draft| draft.time.is_some() || places.is_empty());
        let typed = typed.map(|draft| self.typed_row(&Typed::Item(draft)));
        let first = usize::from(typed.is_some());
        self.rows.set_headings(Headings::Agenda(first, overdue));
        let last = (first + places.len()).checked_sub(1);
        let same = places.iter().position(|p| Some((p.id, p.day)) == item);
        let more = self.rows_at(places, &text, now);
        let typed = typed.into_iter().collect();
        self.rows.set_long(typed, more, keep_selection);
        if let (Some(before), Some(last)) = (selected, last) {
            let same = same.map(|i| first + i);
            // The user goes on with the one now in its place. When it went on
            // its own, the next key must not be for another.
            let next = item.is_none() || self.item_changed.get();
            self.rows.select(same.or(next.then_some(before.min(last))));
        }
        self.item_changed.set(false);
    }

    /// Return in the month or on what is typed.
    pub(super) fn calendar_return(self: &Rc<Self>) {
        let typed = match self.kind() {
            Kind::Reminders => self.typed_in_agenda().map(Typed::Item),
            _ => self.typed(),
        };
        match typed {
            None if self.kind() == Kind::Reminders => {}
            None if self.day_items.get() == 0 => self.new_item(self.calendar().date()),
            None | Some(Typed::Day(_)) => self.enter_day(self.calendar().date(), None),
            Some(Typed::Item(draft)) if draft.is_complete() => self.save_item(draft),
            _ => {}
        }
    }

    /// Adds `draft`, typed in the field.
    fn save_item(&self, draft: Draft) {
        let Some(reminders) = self.reminders.get() else {
            return;
        };
        let (day, added) = (draft.day, describe(&draft));
        let saved = reminders.change(|planner| planner.add(draft, clipboard::now()));
        if let Err(error) = saved {
            return self.footer.set_status(&format!("Not saved: {error}"));
        }
        self.set_query("");
        self.calendar_day.set(day);
        self.refresh();
        self.footer.set_status(&format!("Added: {added}"));
        self.show_hints();
    }

    /// A click on item `id` in row `i` opens it; in `rem:` its actions.
    pub(super) fn open_item(self: &Rc<Self>, i: usize, id: i64, day: NaiveDate) {
        if self.kind() == Kind::Calendar {
            self.open_details(id, day);
        } else {
            self.item_menu(i, id, day);
        }
    }

    /// The actions of item `id` in row `i`.
    pub(super) fn item_menu(&self, i: usize, id: i64, day: NaiveDate) {
        // What is typed stays.
        if self.kind() == Kind::Calendar && self.typed().is_none() {
            self.enter_day(day, Some(id));
        } else {
            self.rows.select(Some(i));
        }
        self.open_actions();
    }

    pub(super) fn item_choices(&self, id: i64, day: NaiveDate, done: bool) -> Vec<Row> {
        let now = clipboard::now();
        let found = self.with_item(id, |i| (i.repeat.is_some(), i.can_snooze(day, now)));
        let Some((repeats, due)) = found else {
            return Vec::new();
        };
        let change = |title: &str, icon: &str, keys: &str, change| {
            let action = Action::ChangeItem { id, day, change };
            choice(title, named_icon(icon), keys, action)
        };
        let edit = |keys| {
            let icon = named_icon("document-edit-symbolic");
            choice("Edit", icon, keys, Action::ItemDetails(id, day))
        };
        let mut rows = match self.kind() {
            Kind::Reminders => {
                let icon = named_icon("x-office-calendar-symbolic");
                let item = Action::Item { id, day, done };
                vec![choice("Open day", icon, "↵", item), edit("Tab")]
            }
            _ => vec![edit("↵")],
        };
        rows.push(if done {
            let icon = "edit-undo-symbolic";
            change("Not done", icon, "Space", ItemChange::Done(false))
        } else {
            let icon = "object-select-symbolic";
            change("Done", icon, "Space", ItemChange::Done(true))
        });
        if due {
            for (title, minutes) in [("Snooze 10 minutes", 10), ("Snooze 1 hour", 60)] {
                let snooze = ItemChange::Snooze(minutes);
                rows.push(change(title, "alarm-symbolic", "", snooze));
            }
        }
        const TRASH: &str = "user-trash-symbolic";
        if repeats {
            rows.push(change("Delete this day", TRASH, "Del", ItemChange::Skip));
            let all = ItemChange::Delete;
            rows.push(change("Delete every repeat", TRASH, "Ctrl+Del", all));
        } else {
            rows.push(change("Delete", TRASH, "Del", ItemChange::Delete));
        }
        rows
    }

    fn with_planner<T>(&self, read: impl FnOnce(&Planner) -> T) -> Option<T> {
        self.reminders.get()?.read(read).ok()
    }

    fn with_item<T>(&self, id: i64, read: impl FnOnce(&Item) -> T) -> Option<T> {
        self.with_planner(|p| p.get(id).map(read)).flatten()
    }

    /// Asks before item `id` goes: on `day` only, for `Skip` and a repeat.
    pub(super) fn ask_item(&self, id: i64, day: NaiveDate, change: ItemChange) {
        let Some((title, repeat)) = self.with_item(id, |i| (i.title.clone(), i.repeat)) else {
            return;
        };
        let (change, text) = match repeat {
            Some(_) if change == ItemChange::Skip => (
                change,
                format!("{title}, only on {}", day.format("%a %-d %b")),
            ),
            Some(repeat) => (ItemChange::Delete, format!("{title}, {repeat}")),
            None => (ItemChange::Delete, title),
        };
        self.asked_item.set(Some((id, day, change)));
        self.dialog
            .ask("Delete", &text, &named_icon("user-trash-symbolic"));
    }

    pub(super) fn change_item(&self, id: i64, day: NaiveDate, change: ItemChange) {
        let Some(reminders) = self.reminders.get() else {
            return;
        };
        self.item_changed.set(self.kind() == Kind::Reminders);
        let changed = reminders.change(|planner| match change {
            ItemChange::Done(done) => planner.set_done(id, day, done),
            ItemChange::Snooze(minutes) => planner.snooze(id, clipboard::now() + 60 * minutes),
            ItemChange::Skip => planner.skip(id, day),
            ItemChange::Delete => planner.delete(id),
        });
        if let Err(error) = changed {
            self.footer.set_status(&format!("Not saved: {error}"));
        }
    }

    pub(super) fn details_open(&self) -> bool {
        self.details.get().is_some_and(Details::is_open)
    }

    /// Edits item `id`, listed on `day`.
    pub(super) fn open_details(self: &Rc<Self>, id: i64, day: NaiveDate) {
        if self.kind() == Kind::Reminders {
            self.open_day(day, Some(id));
        }
        let read = |planner: &Planner| {
            let item = planner.get(id)?;
            Some((item.draft(), planner.texts().of(item)))
        };
        match self.with_planner(read).flatten() {
            Some((draft, Ok(details))) => {
                let text = format!("{}\n{details}", draft.title);
                self.show_details(Some(id), day, &draft, text.trim_end());
            }
            // Shown without its text it could be stored without it.
            Some((_, Err(error))) => {
                self.footer.set_status(&format!("Cannot be read: {error}"));
            }
            None => {}
        }
    }

    /// Writes a new item for `day`, which is one once there is text.
    pub(super) fn new_item(self: &Rc<Self>, day: NaiveDate) {
        if self.with_planner(|_| ()).is_none() {
            // Tells what is wrong with it.
            return self.enter_day(day, None);
        }
        self.show_details(None, day, &new_note(day), "");
    }

    fn show_details(self: &Rc<Self>, id: Option<i64>, day: NaiveDate, draft: &Draft, text: &str) {
        let details = self.details.get_or_init(|| {
            let me = self.me.clone();
            let changed = move |when: &str| {
                if let Some(this) = me.upgrade().filter(|this| this.details_open()) {
                    this.show_when(when);
                }
            };
            let me = self.me.clone();
            let open = move |address: &str| {
                if let Some(this) = me.upgrade() {
                    this.open_url(address);
                }
            };
            let details = Details::new(changed, open);
            let me = self.me.clone();
            // The keys are others in the field that finds.
            self.window.connect_focus_widget_notify(move |_| {
                if let Some(this) = me.upgrade().filter(|this| this.details_open()) {
                    this.show_hints();
                }
            });
            self.body.prepend(&details.root);
            details
        });
        let (format, shown) = (
            self.footer.date_format(),
            self.footer.format_date(draft.day),
        );
        let when = draft.when_text(&shown, &format, Local::now());
        details.open(id, day, &when, text);
        self.calendar_day.set(day);
        self.show_day(day, false);
        self.update_calendar_date_text(true);
        self.footer.set_status(&describe(draft));
        self.show_hints();
    }

    /// Reads when an item opened on `day` is.
    fn read_when(&self, when: &str, day: NaiveDate) -> Option<Draft> {
        rn::planner::parse_when(when, day, Local::now(), &self.footer.date_format())
    }

    /// Tells how the day and time typed for the item are understood.
    fn show_when(&self, when: &str) {
        let draft = self.read_when(when, self.calendar_day.get());
        let told = draft.as_ref().map_or("Not a date or time".into(), describe);
        self.footer.set_status(&told);
    }

    /// Stores the item being edited, and shows the month again.
    pub(super) fn close_details(&self) {
        self.end_details();
    }

    /// The same: the item, if there is one, and the day it is on.
    fn end_details(&self) -> Option<(i64, NaiveDate)> {
        let edited = self.details.get().and_then(Details::close)?;
        self.entry.grab_focus();
        self.footer.set_status("");
        let stored = self.store(edited);
        if self.kind() == Kind::Calendar {
            self.show_day(self.calendar().date(), false);
        }
        stored
    }

    fn store(&self, edited: Edited) -> Option<(i64, NaiveDate)> {
        let Edited { id, day, title, .. } = edited;
        let Some(reminders) = self.reminders.get().filter(|_| !title.is_empty()) else {
            if id.is_some() {
                self.footer.set_status("Without a text it stays as it was");
            }
            return id.map(|id| (id, day));
        };
        let read = |planner: &Planner| {
            let item = planner.get(id?)?;
            Some((item.draft(), planner.texts().of(item)))
        };
        let old = self.with_planner(read).flatten();
        if id.is_some() && old.is_none() {
            // Deleted in the meantime.
            return None;
        }
        let when = edited.when.and_then(|when| {
            let read = self.read_when(&when, day);
            if read.is_none() && !when.trim().is_empty() {
                let kept = format!("Not a date or time: {}", when.trim());
                self.footer.set_status(&kept);
            }
            read
        });
        let before = old.as_ref().map(|(draft, _)| draft.clone());
        let draft = when
            .or_else(|| before.clone())
            .unwrap_or_else(|| new_note(day));
        let draft = Draft { title, ..draft };
        // A repeat stays on the day it was opened on.
        let day = match draft.repeat {
            Some(repeat) if repeat.falls_on(draft.day, day) => day,
            _ => draft.day,
        };
        let same_text = old.is_some_and(|(_, details)| details.as_ref() == Ok(&edited.details));
        if same_text && before.as_ref() == Some(&draft) {
            return id.map(|id| (id, day));
        }
        let now = clipboard::now();
        let stored = reminders.change(|planner| {
            let id = match id {
                Some(id) => {
                    planner.edit(id, draft, now);
                    id
                }
                None => planner.add(draft, now),
            };
            if !same_text {
                planner.set_details(id, &edited.details);
            }
            id
        });
        match stored {
            Ok(id) => Some((id, day)),
            Err(error) => {
                self.footer.set_status(&format!("Not saved: {error}"));
                None
            }
        }
    }

    /// Escape in the item being edited: stores it, and selects it in its day.
    fn leave_details(&self) {
        let stored = self.end_details();
        // The day's list says something else.
        let told = self.footer.status();
        match stored {
            _ if self.searching.get() => {
                let query = self.entry.text();
                self.list_found(query.trim(), stored.map(|(id, _)| id));
            }
            _ if self.typed().is_some() => self.update_calendar(),
            Some((id, day)) => self.enter_day(day, Some(id)),
            None => {}
        }
        self.footer.set_status(&told);
        self.show_hints();
    }

    /// Keys while the details are edited are theirs, but for closing them.
    /// `None` when they are for the rest of the window.
    pub(super) fn details_key(
        &self,
        key: gdk::Key,
        state: gdk::ModifierType,
    ) -> Option<glib::Propagation> {
        let details = self.details.get().filter(|details| details.is_open())?;
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
        let focused = details.has_keys();
        if focused && key != gdk::Key::Escape && !(ctrl && enter) {
            return Some(match details.key(key, state) {
                true => glib::Propagation::Stop,
                false => glib::Propagation::Proceed,
            });
        }
        if focused {
            // Escape ends one thing at a time.
            if key != gdk::Key::Escape || !details.end_find() {
                self.leave_details();
            }
            return Some(glib::Propagation::Stop);
        }
        self.close_details();
        None
    }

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
        !self.calendar().root.get_visible() && !self.in_day.get() && !self.details_open()
    }

    /// Shows `day` in the month, and its items.
    /// With `keep`, the list stays where it is scrolled to.
    pub(super) fn show_day(&self, day: NaiveDate, keep: bool) {
        let calendar = self.calendar();
        let first = calendar::grid(day)[0];
        // A date alone shows what is planned then, and nothing more.
        let typed = self.typed().filter(|typed| !matches!(typed, Typed::Day(_)));
        let (beside, in_day) = (self.list_beside_month(), self.in_day.get());
        let mut overdue = 0;
        let now = clipboard::now();
        self.day_items.set(0);
        let planned = self.reminders.get().map(|reminders| {
            reminders.read(|planner| {
                let items = planner.on(day).into_iter();
                let mut places: Vec<Place> =
                    items.map(|item| Listed::on(item, day).place()).collect();
                self.day_items.set(places.len());
                if beside {
                    let mut others = to_do(planner.items(), now);
                    // A repeat is not told of twice.
                    others.retain(|l| l.day != day && !l.item.falls_on(day));
                    overdue = others.iter().filter(|l| l.overdue).count();
                    places.extend(others.iter().map(Listed::place));
                }
                (places, planner.marks(first))
            })
        });
        let (places, marks) = match planned {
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
        let same_day = calendar.date() == day;
        calendar.show(day, marks);
        let details = self.details_open();
        calendar.root.set_visible(!details && (beside || !in_day));
        self.rows
            .scroller
            .set_visible(!details && (beside || in_day));
        let typed: Vec<Row> = typed.iter().map(|typed| self.typed_row(typed)).collect();
        let is_typed = !typed.is_empty();
        let own = self.day_items.get() + usize::from(is_typed);
        self.rows.set_headings(Headings::Agenda(own, overdue));
        // On another day not an item of a third one, which a key would change.
        let count = places.len() + usize::from(is_typed);
        let last = if same_day { count } else { own }.checked_sub(1);
        let selected = self.rows.selected().zip(last).map(|(i, last)| i.min(last));
        let scrolled = self.rows.scroller.vadjustment();
        let top = scrolled.value();
        self.rows
            .set_long(typed, self.rows_at(places, "", now), keep);
        if in_day {
            self.rows.select(selected.or((own > 0).then_some(0)));
        } else if !is_typed {
            self.rows.select(None);
        }
        if keep && !in_day {
            scrolled.set_value(top);
        }
    }

    /// The planner changed: a day shown is listed again.
    pub fn planner_changed(&self) {
        if !self.window.is_visible() || !self.body.get_visible() {
            return;
        }
        match self.kind() {
            Kind::Reminders => self.show_agenda(true),
            Kind::Calendar if !self.calendar_answers() => {
                self.show_day(self.calendar().date(), true);
            }
            Kind::Calendar => {
                let Some(Typed::Search(query)) = self.typed() else {
                    return;
                };
                let id = match self.current_action() {
                    Some(Action::Item { id, .. }) if !self.rows_stale.get() => Some(id),
                    _ => None,
                };
                self.list_found(&query, id);
            }
            _ => return,
        }
        self.show_hints();
    }

    /// Moves into the list of `day`'s items, to item `id` or the first.
    pub(super) fn enter_day(&self, day: NaiveDate, id: Option<i64>) {
        self.enter_list(day, id, false);
    }

    /// The same; with `others`, those of other days will do if it has none.
    fn enter_list(&self, day: NaiveDate, id: Option<i64>, others: bool) {
        self.close_details();
        self.set_searching(false);
        self.set_query("");
        self.calendar_day.set(day);
        self.in_day.set(true);
        self.show_day(day, false);
        self.rows.make_to(self.day_items.get());
        let is_it = |i: &usize| match self.rows.action(*i) {
            Some(Action::Item { id: found, .. }) => Some(found) == id,
            _ => false,
        };
        let count = self.rows.len();
        if self.day_items.get() == 0 && !(others && count > 0) {
            self.leave_day();
            let broken = self.reminders.get().and_then(|r| r.read(|_| ()).err());
            self.footer.set_status(&match broken {
                Some(error) => format!("No planner: {error}"),
                None => "Nothing planned: type to add".into(),
            });
            return;
        }
        self.rows.select((0..count).find(is_it).or(Some(0)));
        self.update_calendar_date_text(true);
        self.update_calendar_clock();
        self.show_hints();
    }

    /// Back from a day's list to the month.
    fn leave_day(&self) {
        self.in_day.set(false);
        self.show_day(self.calendar().date(), false);
        self.update_calendar_date_text(true);
        self.show_hints();
    }

    /// A click on the month or its buttons.
    pub(super) fn click_calendar(&self, direction: CalendarMove) {
        let calendar = self.calendar();
        if matches!(direction, CalendarMove::Pick(_))
            && calendar.destination(direction) == Some(calendar.date())
        {
            // Else a click there would take away what is typed.
            if !matches!(self.typed(), Some(Typed::Item(_))) {
                self.enter_day(calendar.date(), None);
            }
            return;
        }
        self.in_day.set(false);
        self.move_calendar(direction);
    }

    pub(super) fn calendar_key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        if state.contains(gdk::ModifierType::ALT_MASK) && key.to_lower() == gdk::Key::n {
            self.new_item(self.calendar().date());
            return true;
        }
        let empty = self.entry.text().is_empty();
        if self.searching.get() && empty && key == gdk::Key::BackSpace {
            self.end_search();
            return true;
        }
        if !self.searching.get()
            && empty
            && !ctrl
            && matches!(key, gdk::Key::slash | gdk::Key::KP_Divide)
        {
            self.set_query("/");
            self.refresh();
            return true;
        }
        if self.calendar_answers() {
            if ctrl && key == gdk::Key::Home {
                self.move_calendar(CalendarMove::Today);
                return true;
            }
            // An item that was searched.
            return key == gdk::Key::Tab && self.item_key(key, ctrl);
        }
        let up = key == gdk::Key::Up || ctrl && matches!(key, gdk::Key::k | gdk::Key::p);
        let down = key == gdk::Key::Down || ctrl && matches!(key, gdk::Key::j | gdk::Key::n);
        let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
        if matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab) {
            if self.in_day.get() {
                self.leave_day();
            } else if matches!(self.typed(), None | Some(Typed::Day(_))) {
                // Else what is typed would be gone.
                self.enter_list(self.calendar().date(), None, true);
            }
            return true;
        }
        if self.in_day.get() {
            if key == gdk::Key::BackSpace {
                self.leave_day();
                return true;
            }
            // The list's own, as in every view.
            if (up || down || enter) && self.rows.selected().is_some() {
                return false;
            }
            if up || down {
                self.in_day.set(false);
            }
            if self.item_key(key, ctrl) {
                return true;
            }
        }
        let month_step = if shift { 12 } else { 1 };
        let direction = match key {
            _ if up => CalendarMove::Days(-7),
            _ if down => CalendarMove::Days(7),
            gdk::Key::Page_Up => CalendarMove::Months(-month_step),
            gdk::Key::Page_Down => CalendarMove::Months(month_step),
            gdk::Key::Home if ctrl => CalendarMove::Today,
            gdk::Key::Left if empty && !shift => CalendarMove::Days(-1),
            gdk::Key::Right if empty && !shift => CalendarMove::Days(1),
            _ if enter => {
                self.calendar_return();
                return true;
            }
            gdk::Key::c | gdk::Key::C
                if ctrl && !shift && self.entry.selection_bounds().is_none() =>
            {
                if !matches!(self.typed(), Some(Typed::Unknown | Typed::InvalidTime)) {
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

    /// The keys for the item selected in the list, but for Return. Text in
    /// the field keeps those that edit it.
    pub(super) fn item_key(self: &Rc<Self>, key: gdk::Key, ctrl: bool) -> bool {
        if key == gdk::Key::Tab && self.awaits_first_row() {
            self.first_pick.set(Some(Pick::Edit));
            return true;
        }
        let Some(Action::Item { id, day, done }) = self.current_action() else {
            return false;
        };
        match key {
            _ if key != gdk::Key::Tab && !self.entry.text().is_empty() => return false,
            gdk::Key::space => self.change_item(id, day, ItemChange::Done(!done)),
            gdk::Key::Tab => self.open_details(id, day),
            gdk::Key::Delete | gdk::Key::KP_Delete => {
                let all = ctrl.then_some(ItemChange::Delete);
                self.ask_item(id, day, all.unwrap_or(ItemChange::Skip));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn agenda_hints(&self) -> Vec<Hint> {
        match self.current_action() {
            Some(Action::Item { .. }) => {
                let mut hints = vec![hint("Open day", &["↵"])];
                if self.list_beside_month() && self.entry.text().is_empty() {
                    hints.push(hint("Done", &["Space"]));
                }
                hints
            }
            Some(Action::Typed) => {
                let draft = self.typed_in_agenda().filter(Draft::is_complete);
                draft.iter().map(add_hint).collect()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn calendar_hints(&self) -> Vec<Hint> {
        let mut hints = Vec::new();
        match self.typed() {
            _ if self.in_day.get() => {
                // More would widen a narrow window; the actions have the rest.
                let room = self.list_beside_month();
                if self.rows.len() > 0 {
                    hints.push(hint("Open", &["↵"]));
                    if room {
                        hints.push(hint("Done", &["Space"]));
                    }
                }
                if room || self.rows.len() == 0 {
                    hints.push(hint("Month", &["Tab"]));
                }
                return hints;
            }
            Some(Typed::Item(draft)) => {
                if draft.is_complete() {
                    hints.push(add_hint(&draft));
                }
                return hints;
            }
            Some(Typed::Day(_)) => hints.push(hint("Open day", &["↵"])),
            None if self.day_items.get() > 0 => hints.push(hint("Open day", &["↵"])),
            None => hints.push(hint("New note", &["↵"])),
            _ => {}
        }
        if self.list_beside_month() && self.rows.len() > 0 {
            hints.push(hint("List", &["Tab"]));
        }
        if self.list_beside_month() && self.typed().is_none() {
            hints.push(hint("Search", &["/"]));
        }
        hints.push(hint("Copy date", &["Ctrl", "C"]));
        hints
    }
}

/// A note on `day` still to be written.
fn new_note(day: NaiveDate) -> Draft {
    Draft {
        title: String::new(),
        day,
        time: None,
        repeat: None,
        day_named: true,
        exactly: None,
    }
}

fn add_hint(draft: &Draft) -> Hint {
    let label = match draft.time {
        Some(_) if is_past(draft) => "Add past reminder",
        Some(_) => "Add reminder",
        None => "Add note",
    };
    hint(label, &["↵"])
}

/// Whether nothing will tell of it any more.
fn is_past(draft: &Draft) -> bool {
    let past = |time| draft.day.and_time(time) <= Local::now().naive_local();
    draft.repeat.is_none() && draft.time.is_some_and(past)
}

/// `Mon 4 Jan 10:00, every monday`.
fn describe(draft: &Draft) -> String {
    match draft.repeat {
        Some(repeat) => format!("{}, {repeat}", when(draft.day, draft.time)),
        None if is_past(draft) => format!("{}, past", when(draft.day, draft.time)),
        None => when(draft.day, draft.time),
    }
}

fn item_icon(done: bool, timed: bool) -> &'static str {
    match (done, timed) {
        (true, _) => "object-select-symbolic",
        (false, true) => "alarm-symbolic",
        (false, false) => "text-x-generic-symbolic",
    }
}
