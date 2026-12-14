//! Dates for the calendar view and its command-line query.

use chrono::{Datelike, Days, Local, NaiveDate};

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
pub fn parse(query: &str, today: NaiveDate) -> Option<NaiveDate> {
    let query = query.trim();
    if query.is_empty() {
        return Some(today);
    }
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
    NaiveDate::from_ymd_opt(year, month, day).filter(|date| supported(*date))
}

pub fn grid(date: NaiveDate) -> [NaiveDate; GRID_DAYS] {
    let month = date.with_day(1).expect("every month has a first day");
    let start = month - Days::new(month.weekday().num_days_from_monday().into());
    std::array::from_fn(|i| start + Days::new(i as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_queries_accept_iso_months_and_real_dates() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(parse(" ", today), Some(today));
        for (query, date) in [("2024-02", "2024-02-01"), (" 2024-02-29 ", "2024-02-29")] {
            assert_eq!(parse(query, today).unwrap().to_string(), date);
        }
        for query in ["2023-02-29", "2024-02-00", "0000-01", "2024-2", "2024-0é"] {
            assert_eq!(parse(query, today), None, "{query}");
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
