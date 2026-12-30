//! Items that come again: every day, on some weekdays, every week, month or
//! year, counted from the item's own day. Kept as the recurrence rule an
//! iCalendar file would have (RFC 5545), of which this is a small part.

use chrono::{Datelike, Days, Months, NaiveDate, Weekday, WeekdaySet};
use std::fmt;

const WEEKDAYS: WeekdaySet = WeekdaySet::from_array([
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Daily,
    /// On these weekdays; none are the weekday of the item's day.
    Weekly(WeekdaySet),
    /// On the day of the month of the item's day, or the last one of a month
    /// that is too short.
    Monthly,
    Yearly,
}

impl Repeat {
    /// `words` as typed after `every`: `day`, `weekday`, `week`, `month`,
    /// `year`, or weekdays, `mon, wed and friday`.
    pub fn read(words: &[&str]) -> Option<Self> {
        if let [word] = words {
            match word.to_ascii_lowercase().as_str() {
                "day" => return Some(Self::Daily),
                "weekday" => return Some(Self::Weekly(WEEKDAYS)),
                "week" => return Some(Self::Weekly(WeekdaySet::EMPTY)),
                "month" => return Some(Self::Monthly),
                "year" => return Some(Self::Yearly),
                _ => {}
            }
        }
        let mut days = WeekdaySet::EMPTY;
        for name in words.iter().flat_map(|word| word.split(',')) {
            if !name.is_empty() && !name.eq_ignore_ascii_case("and") {
                days.insert(name.parse().ok()?);
            }
        }
        match days {
            WeekdaySet::EMPTY => None,
            WeekdaySet::ALL => Some(Self::Daily),
            days => Some(Self::Weekly(days)),
        }
    }

    /// The first time on or after `day`, of an item that starts on `start`.
    pub fn next(self, start: NaiveDate, day: NaiveDate) -> Option<NaiveDate> {
        let day = day.max(start);
        match self {
            Self::Daily => Some(day),
            Self::Weekly(days) => day.iter_days().take(7).find(|d| on(days, start, *d)),
            Self::Monthly => next_month(start, day, 1),
            Self::Yearly => next_month(start, day, 12),
        }
    }

    /// The last time on or before `day`; none before `start`.
    pub fn last(self, start: NaiveDate, day: NaiveDate) -> Option<NaiveDate> {
        let found = match self {
            Self::Daily => day,
            Self::Weekly(days) => (0..7)
                .filter_map(|n| day.checked_sub_days(Days::new(n)))
                .find(|d| on(days, start, *d))?,
            Self::Monthly => last_month(start, day, 1)?,
            Self::Yearly => last_month(start, day, 12)?,
        };
        (found >= start).then_some(found)
    }

    pub fn falls_on(self, start: NaiveDate, day: NaiveDate) -> bool {
        self.last(start, day) == Some(day)
    }

    /// The rule of an item that starts on `start`.
    pub fn rule(self, start: NaiveDate) -> String {
        // A plain rule leaves out the months without the day; the last one
        // there is of the 28th up to it is what `next` finds.
        let days = || {
            let days: Vec<String> = (28..=start.day()).map(|day| day.to_string()).collect();
            format!("BYMONTHDAY={};BYSETPOS=-1", days.join(","))
        };
        match self {
            Self::Daily => "FREQ=DAILY".into(),
            Self::Weekly(WeekdaySet::EMPTY) => "FREQ=WEEKLY".into(),
            Self::Weekly(days) => {
                let days: Vec<String> = days
                    .iter(Weekday::Mon)
                    .map(|day| name(day)[..2].to_uppercase())
                    .collect();
                format!("FREQ=WEEKLY;BYDAY={}", days.join(","))
            }
            Self::Monthly if start.day() > 28 => format!("FREQ=MONTHLY;{}", days()),
            Self::Monthly => "FREQ=MONTHLY".into(),
            Self::Yearly if (start.month(), start.day()) == (2, 29) => {
                format!("FREQ=YEARLY;BYMONTH=2;{}", days())
            }
            Self::Yearly => "FREQ=YEARLY".into(),
        }
    }

    /// Reads what `rule` wrote; `None` for any other rule.
    pub fn from_rule(rule: &str, start: NaiveDate) -> Option<Self> {
        let mut parts = rule.split(';');
        let repeat = match parts.next()? {
            "FREQ=DAILY" => Self::Daily,
            "FREQ=WEEKLY" => {
                let days = parts.next().and_then(|part| part.strip_prefix("BYDAY="));
                Self::Weekly(
                    [
                        Weekday::Mon,
                        Weekday::Tue,
                        Weekday::Wed,
                        Weekday::Thu,
                        Weekday::Fri,
                        Weekday::Sat,
                        Weekday::Sun,
                    ]
                    .into_iter()
                    .filter(|day| {
                        let code = name(*day)[..2].to_uppercase();
                        days.is_some_and(|days| days.split(',').any(|d| d == code))
                    })
                    .collect(),
                )
            }
            "FREQ=MONTHLY" => Self::Monthly,
            "FREQ=YEARLY" => Self::Yearly,
            _ => return None,
        };
        (repeat.rule(start) == rule).then_some(repeat)
    }
}

/// As it is typed: `every monday and friday`.
impl fmt::Display for Repeat {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("every ")?;
        match self {
            Self::Daily => f.write_str("day"),
            Self::Weekly(WeekdaySet::EMPTY) => f.write_str("week"),
            Self::Weekly(WEEKDAYS) => f.write_str("weekday"),
            Self::Weekly(days) => {
                let last = days.len().saturating_sub(1);
                for (i, day) in days.iter(Weekday::Mon).enumerate() {
                    f.write_str(match i {
                        0 => "",
                        i if i == usize::from(last) => " and ",
                        _ => ", ",
                    })?;
                    f.write_str(name(day))?;
                }
                Ok(())
            }
            Self::Monthly => f.write_str("month"),
            Self::Yearly => f.write_str("year"),
        }
    }
}

fn name(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "monday",
        Weekday::Tue => "tuesday",
        Weekday::Wed => "wednesday",
        Weekday::Thu => "thursday",
        Weekday::Fri => "friday",
        Weekday::Sat => "saturday",
        Weekday::Sun => "sunday",
    }
}

/// Whether `days`, or without any the weekday of `start`, have `day`.
fn on(days: WeekdaySet, start: NaiveDate, day: NaiveDate) -> bool {
    match days {
        WeekdaySet::EMPTY => day.weekday() == start.weekday(),
        days => days.contains(day.weekday()),
    }
}

/// How many times `step` months fit between the months of `start` and `day`.
fn steps(start: NaiveDate, day: NaiveDate, step: u32) -> Option<u32> {
    let months = |date: NaiveDate| date.year() * 12 + date.month0() as i32;
    Some(u32::try_from(months(day) - months(start)).ok()? / step)
}

/// `n` steps of `step` months after `start`, always counted from there: a
/// short month on the way does not change the day of the later ones.
fn nth(start: NaiveDate, n: u32, step: u32) -> Option<NaiveDate> {
    start.checked_add_months(Months::new(n.checked_mul(step)?))
}

fn next_month(start: NaiveDate, day: NaiveDate, step: u32) -> Option<NaiveDate> {
    let n = steps(start, day, step)?;
    (n..=n + 1)
        .filter_map(|n| nth(start, n, step))
        .find(|date| *date >= day)
}

fn last_month(start: NaiveDate, day: NaiveDate, step: u32) -> Option<NaiveDate> {
    let n = steps(start, day, step)?;
    (n.saturating_sub(1)..=n)
        .rev()
        .filter_map(|n| nth(start, n, step))
        .find(|date| *date <= day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn read(text: &str) -> Option<Repeat> {
        Repeat::read(&text.split(' ').collect::<Vec<_>>())
    }

    /// The first five times.
    fn times(repeat: &str, start: &str) -> Vec<String> {
        let (repeat, start) = (read(repeat).unwrap(), date(start));
        let mut found = Vec::new();
        let mut day = start;
        for _ in 0..5 {
            day = repeat.next(start, day).unwrap();
            found.push(day.format("%m-%d").to_string());
            day = day.succ_opt().unwrap();
        }
        found
    }

    #[test]
    fn repeats_are_counted_from_the_first_day() {
        for (repeat, start, expected) in [
            ("day", "2027-02-27", "02-27 02-28 03-01 03-02 03-03"),
            ("week", "2026-12-30", "12-30 01-06 01-13 01-20 01-27"),
            ("weekday", "2026-12-31", "12-31 01-01 01-04 01-05 01-06"),
            ("mon,fri", "2026-12-28", "12-28 01-01 01-04 01-08 01-11"),
            ("month", "2027-01-31", "01-31 02-28 03-31 04-30 05-31"),
            ("month", "2027-01-15", "01-15 02-15 03-15 04-15 05-15"),
            ("year", "2024-02-29", "02-29 02-28 02-28 02-28 02-29"),
        ] {
            let expected: Vec<&str> = expected.split(' ').collect();
            assert_eq!(times(repeat, start), expected, "every {repeat}");
        }
    }

    #[test]
    fn next_and_last_agree_on_every_day() {
        for repeat in ["day", "week", "weekday", "tue and sat", "month", "year"] {
            let repeat = read(repeat).unwrap();
            for start in ["2024-02-29", "2026-12-31", "2027-03-15"].map(date) {
                assert!(!repeat.falls_on(start, start.pred_opt().unwrap()));
                assert_eq!(repeat.last(start, start.pred_opt().unwrap()), None);
                let days: Vec<NaiveDate> = start.iter_days().take(800).collect();
                let on: Vec<NaiveDate> = days
                    .iter()
                    .copied()
                    .filter(|day| repeat.falls_on(start, *day))
                    .collect();
                assert!(on.len() >= 2);
                for &day in &days {
                    let next = on.iter().copied().find(|d| *d >= day);
                    if next.is_some() {
                        assert_eq!(repeat.next(start, day), next, "{repeat} {start} {day}");
                    }
                    let last = on.iter().copied().rfind(|d| *d <= day);
                    assert_eq!(repeat.last(start, day), last, "{repeat} {start} {day}");
                }
            }
        }
    }

    #[test]
    fn rules_and_names_read_back() {
        for (typed, start, name, rule) in [
            ("day", "2027-01-31", "every day", "FREQ=DAILY"),
            ("Week", "2027-01-31", "every week", "FREQ=WEEKLY"),
            (
                "weekday",
                "2027-01-31",
                "every weekday",
                "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR",
            ),
            (
                "Sun, wed and mon",
                "2027-01-31",
                "every monday, wednesday and sunday",
                "FREQ=WEEKLY;BYDAY=MO,WE,SU",
            ),
            ("month", "2027-01-28", "every month", "FREQ=MONTHLY"),
            (
                "month",
                "2027-01-30",
                "every month",
                "FREQ=MONTHLY;BYMONTHDAY=28,29,30;BYSETPOS=-1",
            ),
            ("year", "2027-01-31", "every year", "FREQ=YEARLY"),
            (
                "year",
                "2024-02-29",
                "every year",
                "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=28,29;BYSETPOS=-1",
            ),
        ] {
            let (repeat, start) = (read(typed).unwrap(), date(start));
            assert_eq!(repeat.to_string(), name);
            assert_eq!(repeat.rule(start), rule);
            assert_eq!(Repeat::from_rule(rule, start), Some(repeat));
        }
        assert_eq!(read("mon,tue,wed,thu,fri,sat,sun"), Some(Repeat::Daily));
        for rule in [
            "",
            "FREQ=HOURLY",
            "FREQ=DAILY;COUNT=3",
            "FREQ=WEEKLY;BYDAY=1MO",
            "FREQ=WEEKLY;INTERVAL=2",
        ] {
            assert_eq!(Repeat::from_rule(rule, date("2027-01-31")), None, "{rule}");
        }
        for text in ["", "and", "other day", "mon tomorrow", "2 weeks"] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
