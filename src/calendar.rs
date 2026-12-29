//! Dates for the calendar view and its command-line query.

mod datetime;

use chrono::{DateTime, Datelike, Days, Local, Months, NaiveDate, TimeDelta};

/// Six weeks, Monday first, including the days beside the shown month.
pub const GRID_DAYS: usize = 42;
pub const ICON: &str = "x-office-calendar";

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

pub fn supported(date: NaiveDate) -> bool {
    (1..=9999).contains(&date.year())
}

/// An empty input opens today; a month input starts on its first day.
/// Relative hours and minutes use elapsed time; longer units use local dates.
pub fn parse(query: &str, now: DateTime<Local>, format: &str) -> Option<NaiveDate> {
    let query = query.trim();
    let date = match query.to_ascii_lowercase().as_str() {
        "" | "today" => Some(now.date_naive()),
        "tomorrow" => now.date_naive().succ_opt(),
        "yesterday" => now.date_naive().pred_opt(),
        lower => absolute(query)
            .or_else(|| NaiveDate::parse_from_str(query, format.trim()).ok())
            .or_else(|| relative(lower, now)),
    }?;
    supported(date).then_some(date)
}

pub enum ResultView {
    Date(NaiveDate),
    Rows(Vec<Answer>),
    InvalidTime,
}

pub struct Answer {
    pub value: String,
    pub description: String,
}

/// A conversion with what a card says of it.
pub struct Conversion {
    /// The row the calendar would list first, date and time in full.
    pub answer: Answer,
    /// The result as the query writes times: `9:00 PM`, `21:00`, with the
    /// date when the query names one or the day is another there.
    pub shown: String,
    /// `Europe/Belgrade (GMT+1 — your time)`, `Unix seconds`.
    pub from_label: String,
    pub to_label: String,
}

pub fn evaluate(query: &str, now: DateTime<Local>, format: &str) -> Option<ResultView> {
    let date = |s| parse(s, now, format);
    if let Some(day) = date(query) {
        return Some(ResultView::Date(day));
    }
    let lower = query.trim().to_ascii_lowercase();
    let q = lower.as_str();
    if let Some(result) = datetime::time_query(q, now) {
        return Some(result);
    }
    if let Some(week) = q.strip_prefix("week ") {
        let day = NaiveDate::from_isoywd_opt(
            now.iso_week().year(),
            week.trim().parse().ok()?,
            chrono::Weekday::Mon,
        )?;
        return Some(ResultView::Date(day));
    }
    let difference = |a: NaiveDate, b: NaiveDate| {
        let days = (a - b).num_days();
        ResultView::Rows(vec![Answer {
            value: format!("{days} {}", if days.abs() == 1 { "day" } else { "days" }),
            description: format!("{b} → {a}"),
        }])
    };
    if let Some(end) = q.strip_prefix("days until ") {
        return Some(difference(date(end)?, now.date_naive()));
    }
    for (op, sign) in [(" + ", 1), (" - ", -1)] {
        if let Some((left, right)) = q.split_once(op) {
            let start = date(left)?;
            if sign < 0
                && let Some(end) = date(right)
            {
                return Some(difference(start, end));
            }
            let day = offset_date(start, right.trim(), sign)?;
            return supported(day).then_some(ResultView::Date(day));
        }
    }
    datetime::convert(q, now, format)
}

/// Root's one answer for a query that names a time and what to convert it to
/// (`3pm GMT to CET`, `now to unix`, `0 to date`): the target, and local time
/// for a timestamp. Dates, bare times and bare numbers stay in the calendar.
pub fn conversion(query: &str, now: DateTime<Local>, format: &str) -> Option<Conversion> {
    let q = query.trim().to_ascii_lowercase();
    if !q.contains(" to ") && !q.contains(" in ") {
        return None;
    }
    datetime::conversion(&q, now, format)
}

fn absolute(query: &str) -> Option<NaiveDate> {
    let bytes = query.as_bytes();
    if !matches!(bytes.len(), 7 | 10)
        || !bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        return None;
    }
    let year = query[..4].parse().ok()?;
    let month = query[5..7].parse().ok()?;
    let day = if bytes.len() == 10 {
        query[8..].parse().ok()?
    } else {
        1
    };
    NaiveDate::from_ymd_opt(year, month, day)
}

fn relative_parts(query: &str) -> Option<(&str, i64)> {
    if let Some(offset) = query.strip_prefix("in ") {
        Some((offset.trim_start(), 1))
    } else {
        Some((query.strip_suffix(" ago")?.trim_end(), -1))
    }
}

/// Elapsed offsets retain the time for the calendar clock, including across midnight.
pub fn relative_time(query: &str, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let lower = query.trim().to_ascii_lowercase();
    let (offset, direction) = relative_parts(&lower)?;
    let result = now.checked_add_signed(elapsed(offset, direction)?)?;
    supported(result.date_naive()).then_some(result)
}

fn relative(query: &str, now: DateTime<Local>) -> Option<NaiveDate> {
    let (offset, direction) = relative_parts(query)?;
    if let Some(delta) = elapsed(offset, direction) {
        return Some(now.checked_add_signed(delta)?.date_naive());
    }
    offset_date(now.date_naive(), offset, direction)
}

fn amount_unit(offset: &str) -> Option<(u32, &str)> {
    let unit_start = offset.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = offset.split_at(unit_start);
    Some((number.parse().ok()?, unit.trim()))
}

fn elapsed(offset: &str, direction: i64) -> Option<TimeDelta> {
    let (amount, unit) = amount_unit(offset)?;
    let signed = i64::from(amount) * direction;
    match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => TimeDelta::try_minutes(signed),
        "h" | "hr" | "hrs" | "hour" | "hours" => TimeDelta::try_hours(signed),
        _ => None,
    }
}

fn offset_date(date: NaiveDate, offset: &str, direction: i64) -> Option<NaiveDate> {
    let (amount, unit) = amount_unit(offset)?;
    let signed = i64::from(amount) * direction;
    match unit {
        "d" | "day" | "days" => date.checked_add_signed(TimeDelta::days(signed)),
        "w" | "week" | "weeks" => date.checked_add_signed(TimeDelta::days(signed * 7)),
        unit @ ("mo" | "month" | "months" | "y" | "yr" | "yrs" | "year" | "years") => {
            let months = match unit {
                "mo" | "month" | "months" => amount,
                _ => amount.checked_mul(12)?,
            };
            if direction > 0 {
                date.checked_add_months(Months::new(months))
            } else {
                date.checked_sub_months(Months::new(months))
            }
        }
        _ => None,
    }
}

pub fn grid(date: NaiveDate) -> [NaiveDate; GRID_DAYS] {
    let month = date.with_day(1).expect("every month has a first day");
    let start = month - Days::new(month.weekday().num_days_from_monday().into());
    std::array::from_fn(|i| start + Days::new(i as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn calendar_queries_accept_iso_months_and_real_dates() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 20, 0, 0).unwrap();
        assert_eq!(parse(" ", now, ""), Some(now.date_naive()));
        for (query, date) in [("2024-02", "2024-02-01"), (" 2024-02-29 ", "2024-02-29")] {
            assert_eq!(parse(query, now, "").unwrap().to_string(), date);
        }
        for query in ["2023-02-29", "2024-02-00", "0000-01", "2024-2", "2024-0é"] {
            assert_eq!(parse(query, now, ""), None, "{query}");
        }
        assert_eq!(
            parse("29. February 2024.", now, "%d. %B %Y.")
                .unwrap()
                .to_string(),
            "2024-02-29"
        );
        assert_eq!(parse("29. February 2023.", now, "%d. %B %Y."), None);
    }

    #[test]
    fn root_answers_only_explicit_conversions() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 20, 0, 0).unwrap();
        let local = DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .with_timezone(&Local);
        let local = local.format("%F %T").to_string();
        for (query, value) in [
            (" 2026-12-14 3pm GMT to CET ", "2026-12-14 16:00:00"),
            ("2026-12-14 15:00 UTC in Tokyo", "2026-12-15 00:00:00"),
            ("2027-01-01 UTC to unix", "1798761600"),
            ("1700000000 to date", local.as_str()),
        ] {
            assert_eq!(
                conversion(query, now, "").unwrap().answer.value,
                value,
                "{query}"
            );
        }
        assert!(conversion("now in Tokyo", now, "").is_some());
        for query in [
            "",
            "now",
            "12am",
            "today",
            "tomorrow",
            "week 42",
            "in 3w",
            "14:30 + 2h",
            "2027-01-01 - today",
            "1700000000",
            "1700000000123",
            "5 in to cm",
            "5 ft to cm",
            "90 min to hours",
            "10 eur in usd",
            "25c to f",
            "now to",
            "now in nowhere",
            "notes to self",
            "2026-03-29 02:30 Belgrade to UTC",
        ] {
            assert!(conversion(query, now, "").is_none(), "{query}");
        }
    }

    #[test]
    fn relative_clock_preserves_elapsed_time() {
        let now = Local.with_ymd_and_hms(2026, 12, 16, 17, 54, 0).unwrap();
        for (query, expected) in [
            ("in 5h", "2026-12-16 22:54"),
            ("in 400 minutes", "2026-12-17 00:34"),
            (" 18 HOURS ago ", "2026-12-15 23:54"),
        ] {
            let target = relative_time(query, now).unwrap();
            assert_eq!(target.format("%F %R").to_string(), expected);
            assert_eq!(parse(query, now, ""), Some(target.date_naive()));
        }
        assert!(relative_time("in 5d", now).is_none());
    }

    #[test]
    fn relative_dates_cross_midnight_and_clamp_month_ends() {
        let now = Local.with_ymd_and_hms(2024, 1, 31, 20, 0, 0).unwrap();
        for (query, date) in [
            ("in 3w", "2024-02-21"),
            ("in 5d", "2024-02-05"),
            ("in 10h", "2024-02-01"),
            ("3 days ago", "2024-01-28"),
            (" 25 HOURS ago ", "2024-01-30"),
            ("in 1 month", "2024-02-29"),
            ("1y ago", "2023-01-31"),
            ("tomorrow", "2024-02-01"),
            ("yesterday", "2024-01-30"),
        ] {
            assert_eq!(parse(query, now, "").unwrap().to_string(), date, "{query}");
        }
        for query in [
            "in -3w",
            "3 days",
            "in 3d ago",
            "in 4294967295 years",
            "in 999999999999w",
        ] {
            assert_eq!(parse(query, now, ""), None, "{query}");
        }
    }

    #[test]
    fn grid_has_six_complete_monday_first_weeks_across_years() {
        let date = NaiveDate::from_ymd_opt(2027, 1, 18).unwrap();
        let days = grid(date);
        assert_eq!(days[0].to_string(), "2026-12-28");
        assert_eq!(days[4].to_string(), "2027-01-01");
        assert_eq!(days[41].to_string(), "2027-02-07");
    }
}
