//! The calendar view's days: the planner's items of the one selected, listed
//! beside the month or, in a narrow window, in its place.

use super::*;
use chrono::{DateTime, Local, NaiveDate};
use rn::calendar::{GRID_DAYS, ResultView};
use rn::planner::{Draft, Item, Listed, agenda, when};

/// The least width, at the default text size, with room for both.
const BESIDE_FROM: f32 = 640.0;
/// The least height of a row, and of all around the list, at the default text
/// size.
const ROW_HEIGHT: f32 = 35.0;
const AROUND_ROWS: f32 = 110.0;

/// What the calendar's field says.
enum Typed {
    Answers(Vec<calendar::Answer>),
    Day(NaiveDate),
    /// An item, which may still be without its title.
    Item(Draft),
    InvalidTime,
    Unknown,
}

impl Launcher {
    /// `None` while the field is empty, unless an item is edited there. What
    /// the calendar answers is no item, but for a time alone, after which a
    /// title can follow.
    fn typed(&self) -> Option<Typed> {
        let (text, now) = (self.entry.text(), Local::now());
        if text.trim().is_empty() {
            return self.editing.get().map(|_| {
                Typed::Item(Draft {
                    title: String::new(),
                    day: self.calendar_day.get(),
                    time: None,
                    repeat: None,
                    day_named: false,
                    exactly: None,
                })
            });
        }
        let format = self.footer.date_format();
        if self.editing.get().is_none() && !calendar::is_time(&text) {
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

    /// The day to show for `draft`: a repeat stays on the one it is edited on.
    fn draft_day(&self, draft: &Draft) -> NaiveDate {
        let day = self.calendar_day.get();
        let stays = |repeat: rn::planner::Repeat| repeat.falls_on(draft.day, day);
        if self.editing.get().is_some() && draft.repeat.is_some_and(stays) {
            day
        } else {
            draft.day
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
                self.footer.set_status("");
                let rows = answers.into_iter().map(calendar_row).collect();
                return self.rows.set(rows, false);
            }
            None => self.calendar_day.get(),
            Some(Typed::Day(day)) => day,
            Some(Typed::Item(ref draft)) => self.draft_day(draft),
            Some(Typed::InvalidTime | Typed::Unknown) => self.calendar().date(),
        };
        self.show_day(day);
        self.update_calendar_date_text(!matches!(typed, Some(Typed::Unknown)));
        if matches!(typed, Some(Typed::InvalidTime)) {
            self.footer
                .set_status("Ambiguous or nonexistent time in source zone");
        }
        self.update_calendar_clock();
    }

    /// Selects another day; an item being typed moves there.
    pub(super) fn move_calendar(&self, direction: CalendarMove) {
        let Some(day) = self.calendar().destination(direction) else {
            return;
        };
        self.calendar_day.set(day);
        match self.typed() {
            Some(Typed::Item(draft)) => {
                if draft.day_named || draft.repeat.is_some() {
                    self.set_query(&Draft { day, ..draft }.line());
                    self.entry.set_position(-1);
                }
            }
            _ => {
                self.editing.set(None);
                self.set_query("");
            }
        }
        self.update_calendar();
        self.show_hints();
    }

    /// The row for what is typed, above the items of `day`. There is always
    /// one, so that these stay in place while it changes.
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
                    let editing = self.editing.get().is_some();
                    row.accessory = if editing { "Save" } else { "Add" }.into();
                } else {
                    (row.title, row.subtitle) =
                        (when(draft.day, draft.time), "Type what it is".into());
                }
            }
            Typed::Day(day) => {
                row.title = day.format("%a %-d %b %Y").to_string();
                row.subtitle = "Type on to add an item".into();
            }
            Typed::InvalidTime => row.subtitle = "Ambiguous or nonexistent time".into(),
            Typed::Answers(_) | Typed::Unknown => {}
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
        // Of a repeat each day is on its own: tomorrow's is not the one that
        // was selected.
        let item_at = |i| match self.rows.action(i) {
            Some(Action::Item { id, day, .. }) => Some((id, day)),
            _ => None,
        };
        let selected = self.rows.selected().filter(|_| keep_selection);
        let item = selected.and_then(item_at);
        let (text, now) = (self.entry.text(), clipboard::now());
        let listed = self.reminders.get().map(|reminders| {
            reminders.read(|planner| {
                let ranker = &mut self.ranker.borrow_mut();
                let listed = agenda(planner.items(), &text, now, ranker);
                let overdue = listed.iter().filter(|l| l.overdue).count();
                let rows = listed.iter().map(|l| agenda_row(l, now));
                (rows.collect::<Vec<_>>(), overdue)
            })
        });
        let (mut rows, overdue) = match listed {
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
        let typed = typed.filter(|draft| draft.time.is_some() || rows.is_empty());
        let first = usize::from(typed.is_some());
        if let Some(draft) = typed {
            rows.insert(0, self.typed_row(&Typed::Item(draft)));
        }
        self.rows.set_headings(Headings::Agenda(first, overdue));
        let last = rows.len().checked_sub(1);
        self.rows.set(rows, keep_selection);
        if let (Some(before), Some(last)) = (selected, last) {
            let same = (0..=last).find(|i| item.is_some() && item_at(*i) == item);
            // The user goes on with the one now in its place. When it went on
            // its own, the next key must not be for another.
            let next = item.is_none() || self.item_changed.get();
            self.rows.select(same.or(next.then_some(before.min(last))));
        }
        self.item_changed.set(false);
    }

    /// Return in the month or on what is typed.
    pub(super) fn calendar_return(&self) {
        let typed = match self.kind() {
            Kind::Reminders => self.typed_in_agenda().map(Typed::Item),
            _ => self.typed(),
        };
        match typed {
            None if self.kind() == Kind::Reminders => {}
            None | Some(Typed::Day(_)) => self.enter_day(self.calendar().date(), None),
            Some(Typed::Item(draft)) if draft.is_complete() => self.save_item(draft),
            _ => {}
        }
    }

    /// Adds `draft`, or saves it as the item being edited.
    fn save_item(&self, draft: Draft) {
        let Some(reminders) = self.reminders.get() else {
            return;
        };
        let (editing, now) = (self.editing.get(), clipboard::now());
        let (day, added) = (self.draft_day(&draft), describe(&draft));
        let saved = reminders.change(|planner| match editing {
            Some((id, _)) => planner.edit(id, draft, now),
            None => drop(planner.add(draft, now)),
        });
        if let Err(error) = saved {
            self.footer.set_status(&format!("Not saved: {error}"));
        } else if let Some((id, _)) = editing {
            self.enter_day(day, Some(id));
        } else {
            self.set_query("");
            self.calendar_day.set(day);
            self.refresh();
            self.footer.set_status(&format!("Added: {added}"));
            self.show_hints();
        }
    }

    /// Puts item `id` in the field, to change it there.
    pub(super) fn edit_item(&self, id: i64) {
        if let Some(line) = self.with_item(id, |item| item.draft().line()) {
            let day = self.calendar().date();
            self.editing.set(Some((id, day)));
            self.calendar_day.set(day);
            self.set_query(&line);
            self.entry.set_position(-1);
            self.update_calendar();
            self.show_hints();
        }
    }

    /// A click on item `id` in row `i`: its actions.
    pub(super) fn open_item(&self, i: usize, id: i64, day: NaiveDate) {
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
        let (title, icon) = match self.kind() {
            Kind::Reminders => ("Open day", "x-office-calendar-symbolic"),
            _ => ("Edit", "document-edit-symbolic"),
        };
        let item = Action::Item { id, day, done };
        let (details, text) = (Action::ItemDetails(id, day), "text-x-generic-symbolic");
        let mut rows = vec![
            choice(title, named_icon(icon), "↵", item),
            choice("Edit details", named_icon(text), "Tab", details),
        ];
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

    fn with_item<T>(&self, id: i64, read: impl FnOnce(&Item) -> T) -> Option<T> {
        let reminders = self.reminders.get()?;
        reminders.read(|p| p.get(id).map(read)).ok().flatten()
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

    /// Edits the longer text of item `id`, in the month's place on `day`.
    pub(super) fn open_details(self: &Rc<Self>, id: i64, day: NaiveDate) {
        if self.kind() == Kind::Reminders {
            self.open_day(day, Some(id));
        }
        let read = |item: &Item| {
            let when = when(day, item.time);
            (item.title.clone(), when, item.details.clone())
        };
        let Some((title, when, text)) = self.with_item(id, read) else {
            return;
        };
        let details = self.details.get_or_init(|| {
            let details = Details::new();
            self.body.prepend(&details.root);
            details
        });
        self.fit_calendar(self.calendar());
        let (month, list) = (&self.calendar().root, &self.rows.scroller);
        if month.is_mapped()
            && let Some(month) = month.compute_bounds(&self.body)
            && let Some(list) = list.compute_bounds(&self.body)
        {
            // Exactly as wide, its margin too, or the list would move.
            let width = list.x() - month.x();
            details.root.set_width_request(width as i32);
        }
        details.open(id, &title, &when, &text);
        self.show_day(day);
        self.show_hints();
    }

    /// Stores the details being edited, and shows the month again.
    pub(super) fn close_details(&self) {
        let Some((id, text)) = self.details.get().and_then(Details::close) else {
            return;
        };
        self.entry.grab_focus();
        if let Some(reminders) = self.reminders.get()
            && let Err(error) = reminders.change(|planner| planner.set_details(id, &text))
        {
            self.footer.set_status(&format!("Not saved: {error}"));
        }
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
        self.close_details();
        focused.then_some(glib::Propagation::Stop)
    }

    /// How many rows are seen without scrolling: more of them take time.
    fn rows_in_sight(&self) -> usize {
        let height = self.window_size.get().1 as f32 / self.text_scale.get();
        ((height - AROUND_ROWS) / ROW_HEIGHT) as usize
    }

    fn list_beside_month(&self) -> bool {
        let (width, _) = self.window_size.get();
        width as f32 / self.text_scale.get() >= BESIDE_FROM
    }

    pub(super) fn fit_calendar(&self, calendar: &Calendar) {
        let (size, scale) = (self.window_size.get(), self.text_scale.get());
        calendar.fit_window(size, scale, self.list_beside_month());
        if let Some(details) = self.details.get() {
            details
                .root
                .set_width_request(calendar.root.width_request());
            details.root.set_hexpand(calendar.root.hexpands());
            details
                .root
                .set_css_classes(&match self.list_beside_month() {
                    true => vec!["item-details", "calendar-beside"],
                    false => vec!["item-details"],
                });
        }
    }

    /// Whether the calendar view answers a query, with rows of their own.
    pub(super) fn calendar_answers(&self) -> bool {
        !self.calendar().root.get_visible() && !self.in_day.get()
    }

    /// Shows `day` in the month, and its items.
    pub(super) fn show_day(&self, day: NaiveDate) {
        let calendar = self.calendar();
        let first = calendar::grid(day)[0];
        let (typed, editing) = (self.typed(), self.editing.get().map(|(id, _)| id));
        let (beside, in_day) = (self.list_beside_month(), self.in_day.get());
        let mut overdue = 0;
        let now = clipboard::now();
        self.day_items.set(0);
        let planned = self.reminders.get().map(|reminders| {
            reminders.read(|planner| {
                let items = planner.on(day);
                let on_day: Vec<i64> = items.iter().map(|item| item.id).collect();
                let items = items.iter().filter(|item| Some(item.id) != editing);
                let row = |item: &&Item| item_row(item, day, item.about(day, now));
                let mut rows: Vec<Row> = items.map(row).collect();
                self.day_items.set(rows.len());
                if beside {
                    let ranker = &mut self.ranker.borrow_mut();
                    let mut others = agenda(planner.items(), "", now, ranker);
                    // A repeat is not told of twice.
                    others.retain(|l| l.day != day && !on_day.contains(&l.item.id));
                    others.truncate(self.rows_in_sight().saturating_sub(rows.len()));
                    overdue = others.iter().filter(|l| l.overdue).count();
                    rows.extend(others.iter().map(|l| agenda_row(l, now)));
                }
                (rows, planner.marks(first))
            })
        });
        let (mut rows, marks) = match planned {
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
        self.rows.scroller.set_visible(beside || in_day && !details);
        if let Some(typed) = &typed {
            rows.insert(0, self.typed_row(typed));
        }
        let own = self.day_items.get() + usize::from(typed.is_some());
        self.rows.set_headings(Headings::Agenda(own, overdue));
        // On another day not an item of a third one, which a key would change.
        let last = if same_day { rows.len() } else { own }.checked_sub(1);
        let selected = self.rows.selected().zip(last).map(|(i, last)| i.min(last));
        self.rows.set(rows, in_day);
        if in_day {
            self.rows.select(selected.or((own > 0).then_some(0)));
        } else if typed.is_none() {
            self.rows.select(None);
        }
    }

    /// The planner changed: a day shown is listed again.
    pub fn planner_changed(&self) {
        if !self.window.is_visible() || !self.body.get_visible() {
            return;
        }
        match self.kind() {
            Kind::Reminders => self.show_agenda(true),
            Kind::Calendar if !self.calendar_answers() => self.show_day(self.calendar().date()),
            _ => return,
        }
        self.show_hints();
    }

    /// Moves into the list of `day`'s items, to item `id` or the first.
    pub(super) fn enter_day(&self, day: NaiveDate, id: Option<i64>) {
        self.close_details();
        self.set_query("");
        self.editing.set(None);
        self.calendar_day.set(day);
        self.in_day.set(true);
        self.show_day(day);
        let is_it = |i: &usize| match self.rows.action(*i) {
            Some(Action::Item { id: found, .. }) => Some(found) == id,
            _ => false,
        };
        let count = self.rows.len();
        if self.day_items.get() == 0 {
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
        self.show_day(self.calendar().date());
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
        let empty = self.entry.text().is_empty();
        // Held to clear the text, it would go on and leave the view.
        if key == gdk::Key::BackSpace && empty && self.editing.get().is_some() {
            return true;
        }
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
                    hints.push(hint("Edit", &["↵"]));
                    if room {
                        hints.push(hint("Details", &["Tab"]));
                        hints.push(hint("Done", &["Space"]));
                    }
                }
                if room || self.rows.len() == 0 {
                    hints.push(hint("Month", &["⌫"]));
                }
                return hints;
            }
            Some(Typed::Item(draft)) => {
                let editing = self.editing.get().is_some();
                if draft.is_complete() {
                    let save = hint("Save", &["↵"]);
                    hints.push(if editing { save } else { add_hint(&draft) });
                }
                if editing {
                    hints.push(hint("Cancel", &["Esc"]));
                }
                return hints;
            }
            Some(Typed::Day(_)) => hints.push(hint("Open day", &["↵"])),
            None if self.day_items.get() > 0 => hints.push(hint("Open day", &["↵"])),
            _ => {}
        }
        hints.push(hint("Copy date", &["Ctrl", "C"]));
        hints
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

/// An item listed with its day.
fn agenda_row(listed: &Listed, now: i64) -> Row {
    Row {
        accessory: listed.when(),
        ..item_row(listed.item, listed.day, listed.about(now))
    }
}

/// `item` as listed on `day`, with what there is `about` it.
fn item_row(item: &Item, day: NaiveDate, about: String) -> Row {
    let done = item.is_done(day);
    Row {
        title: item.title.clone(),
        subtitle: about,
        icon: Icon::Name(item_icon(done, item.time.is_some()).into()),
        accessory: item
            .time
            .map(|time| time.format("%H:%M").to_string())
            .unwrap_or_default(),
        action: Action::Item {
            id: item.id,
            day,
            done,
        },
        card: None,
    }
}
