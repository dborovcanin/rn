//! When reminders are due. An item's time is local: it becomes a moment only
//! here, so that nine o'clock stays nine when the clocks change or the time
//! zone does.

use super::{Item, Planner};
use chrono::{
    DateTime, Local, MappedLocalTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone,
};

/// A reminder to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    pub id: i64,
    /// The day and the time it is planned for. Of a repeat this is one of its
    /// days.
    pub day: NaiveDate,
    pub time: NaiveTime,
    /// Unix seconds: when that is, or the end of its snooze.
    pub at: i64,
}

/// The unix time of `local`: the first one when the clocks are set back over
/// it, the end of the gap when they skip it.
fn moment(
    local: NaiveDateTime,
    zone: impl Fn(NaiveDateTime) -> MappedLocalTime<i64>,
) -> Option<i64> {
    // A zone that moved over the date line skipped a whole day.
    (0..=24 * 60)
        .filter_map(|n| local.checked_add_signed(TimeDelta::minutes(n)))
        .find_map(|local| match zone(local) {
            // chrono does not always have the first one first.
            MappedLocalTime::Ambiguous(one, other) => Some(one.min(other)),
            at => at.single(),
        })
}

pub(super) fn local_day(at: i64) -> Option<NaiveDate> {
    Some(
        DateTime::from_timestamp(at, 0)?
            .with_timezone(&Local)
            .date_naive(),
    )
}

impl Item {
    /// When it is due on `day`; never for a note.
    pub fn at(&self, day: NaiveDate) -> Option<i64> {
        let zone = |local| Local.from_local_datetime(&local).map(|at| at.timestamp());
        moment(day.and_time(self.time?), zone)
    }

    /// Whether it was due on `day` and can still be put off: of a repeat
    /// only the last one can.
    pub fn can_snooze(&self, day: NaiveDate, now: i64) -> bool {
        let last = self.repeat.is_none() || self.shown_day() == day;
        last && !self.is_done(day) && self.at(day).is_some_and(|at| at <= now)
    }

    /// Until when it is put off, if it is on `day`.
    pub fn snoozed(&self, day: NaiveDate, now: i64) -> Option<DateTime<Local>> {
        let until = self.snoozed_until.filter(|until| *until > now)?;
        let until = DateTime::from_timestamp(until, 0)?.with_timezone(&Local);
        self.can_snooze(day, now).then_some(until)
    }

    /// When it is due next, after `now`.
    fn next_due(&self, now: i64) -> Option<i64> {
        let snoozed = self.snoozed_until.filter(|at| *at > now);
        let next = self.next_open(now.max(self.handled_until));
        [snoozed, next].into_iter().flatten().min()
    }

    /// The first time after `after` that is not ticked off or left out.
    fn next_open(&self, after: i64) -> Option<i64> {
        let Some(repeat) = self.repeat else {
            return self.at(self.day).filter(|at| *at > after && !self.done);
        };
        let mut from = local_day(after)?;
        loop {
            let day = repeat.next(self.day, from)?;
            let at = self.at(day)?;
            if at > after && !self.days.contains_key(&day) {
                return Some(at);
            }
            from = day.succ_opt()?;
        }
    }

    /// What is due at `now` and not shown yet. Of a repeat only the last one:
    /// after a week away one reminder is enough.
    fn due(&self, now: i64) -> Option<Due> {
        let time = self.time?;
        let due = |day, at| Due {
            id: self.id,
            day,
            time,
            at,
        };
        let scheduled = self.last_open(now).map(|(day, at)| due(day, at));
        // Snoozed is what was shown last.
        let snoozed = self.snoozed_until.filter(|at| *at <= now);
        scheduled.or_else(|| Some(due(self.shown_day(), snoozed?)))
    }

    /// The day that was shown last, which is the one a snooze is about.
    pub(super) fn shown_day(&self) -> NaiveDate {
        let last = || {
            let repeat = self.repeat?;
            let day = repeat.last(self.day, local_day(self.handled_until)?)?;
            // A snooze can end after midnight, before that day's own time.
            if self.at(day)? > self.handled_until {
                return repeat.last(self.day, day.pred_opt()?);
            }
            Some(day)
        };
        last().unwrap_or(self.day)
    }

    fn last_open(&self, now: i64) -> Option<(NaiveDate, i64)> {
        let mut until = local_day(now)?;
        loop {
            let day = match self.repeat {
                Some(repeat) => repeat.last(self.day, until)?,
                None => self.day,
            };
            let at = self.at(day)?;
            if at <= self.handled_until {
                return None;
            }
            if at <= now && !self.done && !self.days.contains_key(&day) {
                return Some((day, at));
            }
            self.repeat?;
            until = day.pred_opt()?;
        }
    }
}

impl Planner {
    /// When the next reminder is due, after `now`, in unix seconds.
    pub fn next_due(&self, now: i64) -> Option<i64> {
        self.items.iter().filter_map(|i| i.next_due(now)).min()
    }

    /// The reminders due at `now` that were not shown, oldest first.
    pub fn due(&self, now: i64) -> Vec<Due> {
        let mut due: Vec<Due> = self.items.iter().filter_map(|i| i.due(now)).collect();
        due.sort_by_key(|due| due.at);
        due
    }

    /// Whether `due` is still to be done as it was shown: its item can be
    /// planned for another time since, which that says nothing about.
    pub fn still_due(&self, due: &Due) -> bool {
        self.get(due.id).is_some_and(|item| {
            let planned = item.time == Some(due.time) && item.falls_on(due.day);
            planned && !item.is_done(due.day)
        })
    }

    /// `due` was shown, and is not due again.
    pub fn shown(&mut self, due: Due) {
        self.change(due.id, |item| {
            item.handled_until = item.handled_until.max(due.at);
            item.snoozed_until = item.snoozed_until.filter(|at| *at > due.at);
        });
    }

    /// Has item `id` shown again at `until`.
    pub fn snooze(&mut self, id: i64, until: i64) {
        self.change(id, |item| item.snoozed_until = Some(until));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{Draft, parse};

    const HOUR: i64 = 3600;

    fn unix(local: &str) -> i64 {
        let local = NaiveDateTime::parse_from_str(local, "%Y-%m-%d %H:%M").unwrap();
        Local
            .from_local_datetime(&local)
            .earliest()
            .unwrap()
            .timestamp()
    }

    fn draft(text: &str, now: i64) -> Draft {
        let now = DateTime::from_timestamp(now, 0)
            .unwrap()
            .with_timezone(&Local);
        parse(text, now.date_naive(), now, "").unwrap()
    }

    /// A planner with `text` added on Wednesday, December 30, 2026, 10:00.
    fn planner(text: &str) -> (Planner, i64) {
        let now = unix("2026-12-30 10:00");
        let mut planner = Planner::in_memory();
        planner.add(draft(text, now), now);
        (planner, now)
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn a_reminder_is_due_once_at_its_time() {
        let (mut planner, now) = planner("14:00 call");
        let at = unix("2026-12-30 14:00");
        assert_eq!(planner.next_due(now), Some(at));
        assert_eq!(planner.due(at - 1), []);
        let due = planner.due(at)[0];
        assert_eq!((due.day, due.at), (day("2026-12-30"), at));
        // Not shown yet, but nothing to wake up for.
        assert_eq!(planner.next_due(at), None);
        assert_eq!(planner.due(at + 90 * HOUR), [due]);
        planner.shown(due);
        assert_eq!(planner.due(at + 90 * HOUR), []);
    }

    #[test]
    fn notes_past_times_and_ticked_items_are_not_due() {
        for text in ["buy milk", "today 9am call", "yesterday 14:00 call"] {
            let (planner, now) = planner(text);
            assert_eq!(planner.next_due(now), None, "{text}");
            assert_eq!(planner.due(now + 900 * HOUR), [], "{text}");
        }
        let (mut planner, now) = planner("14:00 call");
        planner.set_done(1, day("2026-12-30"), true);
        assert_eq!(planner.next_due(now), None);
        assert_eq!(planner.due(now + 9 * HOUR), []);
        planner.set_done(1, day("2026-12-30"), false);
        assert!(planner.next_due(now).is_some());
    }

    #[test]
    fn a_snoozed_reminder_is_due_again() {
        let (mut planner, _) = planner("14:00 call");
        let at = unix("2026-12-30 14:00");
        planner.shown(planner.due(at)[0]);
        planner.snooze(1, at + 600);
        assert_eq!(planner.next_due(at + 5), Some(at + 600));
        let item = planner.get(1).unwrap();
        let until = |now| item.snoozed(item.day, now).map(|until| until.timestamp());
        assert_eq!((until(at + 5), until(at + 600)), (Some(at + 600), None));
        assert!(item.can_snooze(item.day, at) && !item.can_snooze(item.day, at - 1));
        assert_eq!(planner.due(at + 599), []);
        let due = planner.due(at + 600)[0];
        assert_eq!((due.day, due.at), (day("2026-12-30"), at + 600));
        planner.shown(due);
        assert_eq!(planner.due(at + 9 * HOUR), []);
        planner.snooze(1, at + 10 * HOUR);
        planner.set_done(1, due.day, true);
        assert_eq!(planner.next_due(at), None);
    }

    #[test]
    fn of_a_repeat_only_the_last_missed_one_is_due() {
        let (mut planner, now) = planner("every day 14:00 stretch");
        let at = |day: &str| unix(&format!("{day} 14:00"));
        planner.set_done(1, day("2026-12-31"), true);
        assert_eq!(planner.next_due(now), Some(at("2026-12-30")));
        let first = planner.due(at("2026-12-31"))[0];
        assert_eq!(first.day, day("2026-12-30"));
        assert_eq!(planner.next_due(first.at), Some(at("2027-01-01")));

        let last = planner.due(at("2027-01-05") + HOUR);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].day, day("2027-01-05"));
        planner.shown(last[0]);
        assert_eq!(planner.due(at("2027-01-06") - 1), []);
        // The snooze is over before the next one, and about the last.
        planner.snooze(1, last[0].at + 600);
        let snoozed = planner.due(last[0].at + 700)[0];
        assert_eq!((snoozed.day, snoozed.at), (last[0].day, last[0].at + 600));
        let item = planner.get(1).unwrap();
        let can = |text| item.can_snooze(day(text), last[0].at + 700);
        assert!(can("2027-01-05") && !can("2027-01-04") && !can("2027-01-06"));
        // And with the next one there is nothing left of it.
        let next = planner.due(at("2027-01-06"))[0];
        assert_eq!(next.day, day("2027-01-06"));
        planner.shown(next);
        assert_eq!(planner.due(at("2027-01-06") + 9 * HOUR), []);
    }

    #[test]
    fn what_was_due_is_not_at_another_time() {
        let (mut planner, now) = planner("14:00 call");
        let due = planner.due(unix("2026-12-30 14:00"))[0];
        for (text, still) in [
            ("today 14:00 call Ana", true),
            ("today 13:00 call", false),
            ("today 15:00 call", false),
            ("tomorrow 14:00 call", false),
            ("every day 14:00 call", true),
            ("today call", false),
        ] {
            planner.edit(1, draft(text, now), now);
            assert_eq!(planner.still_due(&due), still, "{text}");
        }
        planner.edit(1, draft("today 14:00 call", now), now);
        planner.set_done(1, due.day, true);
        assert!(!planner.still_due(&due));
    }

    #[test]
    fn a_snooze_past_midnight_stays_with_its_day() {
        let (mut planner, _) = planner("every day 23:50 lights out");
        let evening = unix("2026-12-30 23:50");
        planner.shown(planner.due(evening)[0]);
        for snoozes in 1..=2 {
            planner.snooze(1, evening + snoozes * HOUR);
            let due = planner.due(evening + snoozes * HOUR)[0];
            assert_eq!(due.day, day("2026-12-30"), "{snoozes}");
            planner.shown(due);
        }
        planner.snooze(1, evening + 3 * HOUR);
        // Another day is not what is snoozed.
        planner.set_done(1, day("2027-01-02"), true);
        planner.skip(1, day("2027-01-03"));
        assert_eq!(
            planner.next_due(evening + 2 * HOUR),
            Some(evening + 3 * HOUR)
        );
        planner.set_done(1, day("2026-12-30"), true);
        let next = Some(unix("2026-12-31 23:50"));
        assert_eq!(planner.next_due(evening + 2 * HOUR), next);
    }

    #[test]
    fn a_time_the_clocks_skip_or_repeat_is_due_once() {
        // 02:00 to 03:00 is skipped on the 28th, repeated on the 31st.
        let zone = |local: NaiveDateTime| {
            let at = local.and_utc().timestamp();
            match (local.format("%d %H").to_string().as_str(), at) {
                ("28 02", _) => MappedLocalTime::None,
                ("31 02", at) if at % 7200 == 0 => MappedLocalTime::Ambiguous(at, at + HOUR),
                ("31 02", at) => MappedLocalTime::Ambiguous(at + HOUR, at),
                (_, at) => MappedLocalTime::Single(at),
            }
        };
        let at = |local: &str| {
            let local = NaiveDateTime::parse_from_str(local, "%Y-%m-%d %H:%M").unwrap();
            let found = DateTime::from_timestamp(moment(local, zone).unwrap(), 0);
            found.unwrap().format("%d %H:%M").to_string()
        };
        assert_eq!(at("2027-03-28 01:30"), "28 01:30");
        assert_eq!(at("2027-03-28 02:10"), "28 03:00");
        assert_eq!(at("2027-03-28 02:30"), "28 03:00");
        assert_eq!(at("2027-03-31 02:00"), "31 02:00");
        assert_eq!(at("2027-03-31 02:30"), "31 02:30");
    }

    /// As in the hour that the clocks repeat, where a time says less than
    /// what it was counted from.
    #[test]
    fn a_time_counted_from_now_is_exact() {
        let now = unix("2026-12-30 10:00");
        let typed = draft("in 20m check oven", now);
        assert_eq!(typed.exactly, Some(now + 20 * 60));
        assert_eq!(draft("10:20 check oven", now).exactly, None);
        assert_eq!(draft("every day in 20m stretch", now).exactly, None);
        let mut planner = Planner::in_memory();
        planner.add(typed.clone(), now);
        assert_eq!(planner.next_due(now), typed.exactly);
        assert_eq!(planner.get(1).unwrap().snoozed_until, None);
        // The clock shows 10:20 again an hour later.
        let second = now + 20 * 60 + HOUR;
        let typed = Draft {
            exactly: Some(second),
            ..typed
        };
        for id in [1, 2] {
            match id {
                1 => planner.edit(id, draft("11:00 call", now), now),
                _ => drop(planner.add(typed.clone(), now)),
            }
            planner.edit(id, typed.clone(), now);
            assert_eq!(planner.next_due(now), Some(second), "{id}");
            assert_eq!(planner.due(second - 1), [], "{id}");
            let due = planner.due(second)[0];
            assert_eq!((due.id, due.at), (id, second));
            planner.shown(due);
            assert_eq!(planner.due(second + 9 * HOUR), [], "{id}");
        }
    }
}
