//! The planner: reminders and notes on the calendar's days. An item with a
//! time is a reminder, one without a note. All of them are held in memory by
//! the daemon and kept in `$XDG_DATA_HOME/rn/planner.db`.

mod agenda;
mod due;
mod parse;
mod repeat;
mod store;
mod texts;

pub use agenda::{Listed, Place, agenda, all, search, to_do, when};
pub use due::Due;
pub use parse::{Draft, parse, parse_when};
pub use repeat::Repeat;
pub use texts::Texts;

use chrono::{NaiveDate, NaiveTime, Utc};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use store::{Change, Writer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: i64,
    pub title: String,
    /// More about it, in any number of lines. Only once this run of rn
    /// changed it: else the store has it (see `Texts`).
    details: Option<Arc<str>>,
    /// The first one, when it repeats.
    pub day: NaiveDate,
    pub time: Option<NaiveTime>,
    pub repeat: Option<Repeat>,
    /// Ticked off; a repeat's days are each on their own, in `days`.
    done: bool,
    /// Unix seconds: what was due up to then has been shown, or was past when
    /// the item got its time.
    pub handled_until: i64,
    pub snoozed_until: Option<i64>,
    days: BTreeMap<NaiveDate, DayState>,
    /// Unix seconds: when its text, or the day, time or repeat it is for, was
    /// changed last. Not when it was ticked off, put off or shown.
    pub edited_at: i64,
}

/// What became of one day of a repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DayState {
    Done,
    /// Deleted, the other days are not.
    Skipped,
}

impl DayState {
    fn name(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }

    fn read(name: &str) -> Option<Self> {
        [Self::Done, Self::Skipped]
            .into_iter()
            .find(|state| state.name() == name)
    }
}

impl Item {
    pub fn falls_on(&self, day: NaiveDate) -> bool {
        match self.repeat {
            None => day == self.day,
            Some(repeat) => !self.skips(day) && repeat.falls_on(self.day, day),
        }
    }

    fn skips(&self, day: NaiveDate) -> bool {
        self.days.get(&day) == Some(&DayState::Skipped)
    }

    pub fn is_done(&self, day: NaiveDate) -> bool {
        self.done || self.days.get(&day) == Some(&DayState::Done)
    }

    /// Of a repeat only when `day` is the snoozed one.
    fn end_snooze(&mut self, day: NaiveDate) {
        if self.repeat.is_none() || self.shown_day() == day {
            self.snoozed_until = None;
        }
    }

    /// As it would be typed, to edit it (see `Draft::line`).
    pub fn draft(&self) -> Draft {
        Draft {
            title: self.title.clone(),
            day: self.day,
            time: self.time,
            repeat: self.repeat,
            day_named: true,
            exactly: None,
        }
    }

    /// Of the two times a clock that is set back shows its time, `exactly`
    /// can be the second one: then it is as if put off to that.
    fn due_exactly(&mut self, exactly: Option<i64>) {
        if let (Some(first), Some(second)) = (self.at(self.day), exactly)
            && first < second
        {
            self.handled_until = self.handled_until.max(first);
            self.snoozed_until = Some(second);
        }
    }
}

pub struct Planner {
    /// By id.
    items: Arc<Vec<Item>>,
    texts: Texts,
    /// Ids are not used again while rn runs: a notification may still be
    /// about an item that is deleted.
    last_id: i64,
    writer: Writer,
}

impl Planner {
    /// The planner in `dir` (normally `dirs::data()`), with all its items.
    /// Without a store that can be written there is none, and the error says
    /// why. `failed` gets the reason when later changes cannot be stored for
    /// now.
    pub fn open(dir: &Path, failed: async_channel::Sender<String>) -> Result<Self, String> {
        let conn = store::open(dir)?;
        let (mut items, last_id) = store::load(&conn)?;
        let unsaved = store::unsaved(dir);
        store::merge(&mut items, &unsaved);
        Ok(Self {
            last_id: items.last().map_or(0, |item| item.id).max(last_id),
            items: Arc::new(items),
            texts: Texts::open(dir)?,
            writer: Writer::start(conn, dir, unsaved, failed)?,
        })
    }

    /// Waits for the changes so far to be stored, or kept for the next daemon.
    /// The error says why some are lost.
    pub fn close(mut self) -> Result<(), String> {
        // The last connection tidies up the file, if it can write.
        self.texts = Texts::default();
        self.writer.finish()
    }

    /// The items in `dir` and their details, for reading only.
    pub fn read(dir: &Path) -> Result<(Vec<Item>, Texts), String> {
        Ok((store::read_only(dir)?, Texts::open(dir)?))
    }

    /// One of its own, not in a file.
    #[cfg(test)]
    fn in_memory() -> Self {
        let conn = store::in_memory().unwrap();
        Self {
            items: Arc::default(),
            texts: Texts::default(),
            last_id: 0,
            writer: Writer::start(
                conn,
                Path::new(""),
                Vec::new(),
                async_channel::unbounded().0,
            )
            .unwrap(),
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The items as they are now, for another thread.
    pub fn snapshot(&self) -> Arc<Vec<Item>> {
        self.items.clone()
    }

    pub fn texts(&self) -> &Texts {
        &self.texts
    }

    pub fn get(&self, id: i64) -> Option<&Item> {
        let i = self.items.binary_search_by_key(&id, |item| item.id).ok()?;
        Some(&self.items[i])
    }

    /// The items of `day`: the reminders by time, then the notes.
    pub fn on(&self, day: NaiveDate) -> Vec<&Item> {
        let mut items: Vec<&Item> = self.items.iter().filter(|i| i.falls_on(day)).collect();
        items.sort_by_key(|item| (item.time.is_none(), item.time, item.id));
        items
    }

    /// Which of the `N` days from `first` have items.
    pub fn marks<const N: usize>(&self, first: NaiveDate) -> [bool; N] {
        let mut marks = [false; N];
        let index = |day: NaiveDate| {
            let index = usize::try_from((day - first).num_days()).ok()?;
            (index < N).then_some(index)
        };
        for item in self.items.iter() {
            let Some(repeat) = item.repeat else {
                if let Some(i) = index(item.day) {
                    marks[i] = true;
                }
                continue;
            };
            let mut from = first;
            while let Some(day) = repeat.next(item.day, from)
                && let Some(i) = index(day)
                && let Some(after) = day.succ_opt()
            {
                marks[i] |= !item.skips(day);
                from = after;
            }
        }
        marks
    }

    /// Adds `draft` at `now`, in unix seconds; its id.
    pub fn add(&mut self, draft: Draft, now: i64) -> i64 {
        self.last_id += 1;
        let mut item = Item {
            id: self.last_id,
            title: draft.title,
            details: Some("".into()),
            day: draft.day,
            time: draft.time,
            repeat: draft.repeat,
            done: false,
            handled_until: now,
            snoozed_until: None,
            days: BTreeMap::new(),
            edited_at: Utc::now().timestamp(),
        };
        item.due_exactly(draft.exactly);
        self.writer.send(Change::Save(Box::new(item.clone())));
        Arc::make_mut(&mut self.items).push(item);
        self.last_id
    }

    /// Makes item `id` what `draft` says. At another time it is due again,
    /// from `now` on.
    pub fn edit(&mut self, id: i64, draft: Draft, now: i64) {
        self.change(id, |item| {
            let moved = (draft.day, draft.repeat) != (item.day, item.repeat);
            if moved {
                item.days.clear();
            }
            let timed = moved || draft.time != item.time;
            item.title = draft.title;
            (item.day, item.time, item.repeat) = (draft.day, draft.time, draft.repeat);
            if timed {
                (item.done, item.handled_until, item.snoozed_until) = (false, now, None);
                item.due_exactly(draft.exactly);
            }
        });
    }

    pub fn set_details(&mut self, id: i64, details: &str) {
        let old = self.get(id).map(|item| self.texts.of(item));
        if old.is_some_and(|old| old.as_deref() != Ok(details)) {
            self.change(id, |item| item.details = Some(details.into()));
        }
    }

    /// Ticks item `id` off, or not; of a repeat only its `day`.
    pub fn set_done(&mut self, id: i64, day: NaiveDate, done: bool) {
        self.change(id, |item| {
            item.end_snooze(day);
            match item.repeat {
                None => item.done = done,
                Some(_) if done => drop(item.days.insert(day, DayState::Done)),
                Some(_) => drop(item.days.remove(&day)),
            }
        });
    }

    /// Leaves out one `day` of repeat `id`.
    pub fn skip(&mut self, id: i64, day: NaiveDate) {
        self.change(id, |item| {
            item.end_snooze(day);
            item.days.insert(day, DayState::Skipped);
        });
    }

    pub fn delete(&mut self, id: i64) {
        Arc::make_mut(&mut self.items).retain(|item| item.id != id);
        self.writer.send(Change::Delete(id));
    }

    /// Changes item `id`, if it is still there, and has it stored.
    fn change(&mut self, id: i64, change: impl FnOnce(&mut Item)) {
        let Ok(i) = self.items.binary_search_by_key(&id, |item| item.id) else {
            return;
        };
        let item = &mut Arc::make_mut(&mut self.items)[i];
        let before = item.clone();
        change(item);
        if *item != before {
            let when = |item: &Item| (item.day, item.time, item.repeat);
            if when(item) != when(&before)
                || item.title != before.title
                || item.details != before.details
            {
                item.edited_at = Utc::now().timestamp();
            }
            let item = Box::new(item.clone());
            self.writer.send(Change::Save(item));
        }
    }
}

#[cfg(test)]
mod tests;
