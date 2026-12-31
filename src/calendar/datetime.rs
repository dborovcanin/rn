//! Offline timezone and Unix conversions, for the calendar and root.
use super::{Answer, Conversion, ResultView, elapsed, parse, supported};
use chrono::{DateTime, Local, NaiveTime, TimeDelta};
use jiff::{Timestamp, tz::TimeZone};

/// Abbreviations and their fixed offsets, as POSIX rules, whose sign is
/// inverted: `CET-1` is UTC+1. CET stays UTC+1 in summer; that is CEST.
/// Left out for naming several zones: CST, IST and BST.
const ABBREVIATIONS: &[&str] = &[
    "GMT0",
    "WET0",
    "WEST-1",
    "CET-1",
    "CEST-2",
    "EET-2",
    "EEST-3",
    "MSK-3",
    "SGT-8",
    "HKT-8",
    "AWST-8",
    "JST-9",
    "KST-9",
    "ACST-9:30",
    "AEST-10",
    "ACDT-10:30",
    "AEDT-11",
    "NZST-12",
    "NZDT-13",
    "EDT4",
    "EST5",
    "CDT5",
    "MDT6",
    "MST7",
    "PDT7",
    "PST8",
    "AKDT8",
    "AKST9",
    "HST10",
];

/// A zone and its cities a line, `Europe/Berlin|cologne|dresden|`, written by
/// `scripts/cities.py` from GeoNames.
const CITIES: &str = include_str!("cities.txt");

fn abbreviation(name: &str) -> Option<TimeZone> {
    let rule = ABBREVIATIONS.iter().find(|rule| {
        rule.trim_end_matches(|c: char| !c.is_ascii_alphabetic())
            .eq_ignore_ascii_case(name)
    })?;
    TimeZone::posix(rule).ok()
}

/// `utc+2`, `gmt-3`, `utc+5:30`.
fn utc_offset(name: &str) -> Option<TimeZone> {
    let offset = name
        .strip_prefix("utc")
        .or_else(|| name.strip_prefix("gmt"))?
        .trim_start();
    let inverted = match offset.chars().next()? {
        '+' => '-',
        '-' => '+',
        _ => return None,
    };
    let (hours, minutes) = offset[1..].split_once(':').unwrap_or((&offset[1..], "00"));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !matches!(hours.len(), 1 | 2) || minutes.len() != 2 || !digits(hours) || !digits(minutes) {
        return None;
    }
    let (h, m): (u32, u32) = (hours.parse().ok()?, minutes.parse().ok()?);
    if m > 59 || h * 60 + m > 14 * 60 {
        return None;
    }
    TimeZone::posix(&format!("UTC{inverted}{h}:{m:02}")).ok()
}

fn zone(name: &str) -> Option<TimeZone> {
    let name = name.trim();
    match name {
        "local" | "" => return TimeZone::try_system().ok(),
        "utc" => return Some(TimeZone::UTC),
        _ => {}
    }
    if let Some(tz) = abbreviation(name).or_else(|| utc_offset(name)) {
        return Some(tz);
    }
    let key = name.replace(' ', "_");
    if key.contains('/') {
        return TimeZone::get(&key).ok();
    }
    database_city(&key).or_else(|| city(name))
}

/// The zone named after the city `key`, when it is one zone, under however
/// many names (Europe/Istanbul is Asia/Istanbul).
fn database_city(key: &str) -> Option<TimeZone> {
    let mut cities = jiff::tz::db().available().filter(|id| {
        id.as_str()
            .rsplit_once('/')
            .is_some_and(|(region, city)| region != "Etc" && city.eq_ignore_ascii_case(key))
    });
    let found = TimeZone::get(cities.next()?.as_str()).ok()?;
    cities
        .all(|id| TimeZone::get(id.as_str()).is_ok_and(|other| same_rules(&found, &other)))
        .then_some(found)
}

/// The zone of a larger city, or of a nickname such as `ny`. Of several
/// cities sharing a name it is the largest.
fn city(name: &str) -> Option<TimeZone> {
    let key = format!("|{}|", city_key(name));
    let at = memchr::memmem::find(CITIES.as_bytes(), key.as_bytes())?;
    let line = CITIES[..at].rsplit('\n').next()?;
    TimeZone::get(line.split('|').next()?).ok()
}

/// `St. Louis` and `Saint-Louis` as the table writes them, `st louis`.
fn city_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    for word in name.split([' ', '-', '_']) {
        let word = word.replace(['.', '\'', '’', '|'], "").to_lowercase();
        if word.is_empty() {
            continue;
        }
        if !key.is_empty() {
            key.push(' ');
        }
        key.push_str(if word == "saint" { "st" } else { &word });
    }
    key
}

/// Whether two zones are one under different names; `==` compares names too.
fn same_rules(a: &TimeZone, b: &TimeZone) -> bool {
    let changes = |tz: &TimeZone| {
        tz.following(Timestamp::MIN)
            .map(|t| (t.timestamp(), t.offset(), t.abbreviation().to_string()))
            .collect::<Vec<_>>()
    };
    a.to_offset(Timestamp::MIN) == b.to_offset(Timestamp::MIN) && changes(a) == changes(b)
}

/// `14:30`, `14:30:05`, `2:30pm`, `2pm`; in lower case.
pub(crate) fn clock(s: &str) -> Option<NaiveTime> {
    ["%H:%M", "%H:%M:%S", "%I:%M%P"]
        .iter()
        .find_map(|fmt| NaiveTime::parse_from_str(s, fmt).ok())
        .or_else(|| {
            let h = s
                .strip_suffix("am")
                .or_else(|| s.strip_suffix("pm"))?
                .parse::<u32>()
                .ok()?;
            if !(1..=12).contains(&h) {
                return None;
            }
            NaiveTime::from_hms_opt(h % 12 + if s.ends_with("pm") { 12 } else { 0 }, 0, 0)
        })
}

/// When `tz` shows `time` on `day` (`YYYY-MM-DD`); an error when clocks
/// changing there make that moment happen twice or not at all.
fn instant(day: &str, time: NaiveTime, tz: &TimeZone) -> Option<Result<Timestamp, jiff::Error>> {
    let civil = format!("{day}T{time}").parse().ok()?;
    let zoned = tz.to_ambiguous_zoned(civil).unambiguous();
    Some(zoned.map(|z| z.timestamp()))
}

pub(super) fn time_query(query: &str, now: DateTime<Local>) -> Option<ResultView> {
    let (base, delta) = if let Some((base, offset)) = query.split_once(" + ") {
        (base.trim(), elapsed(offset.trim(), 1)?)
    } else if let Some((base, offset)) = query.split_once(" - ") {
        (base.trim(), elapsed(offset.trim(), -1)?)
    } else {
        (query, TimeDelta::zero())
    };
    let start = if base == "now" {
        now
    } else {
        let time = clock(base)?;
        let today = now.date_naive().to_string();
        let Ok(ts) = instant(&today, time, &zone("local")?)? else {
            return Some(ResultView::InvalidTime);
        };
        DateTime::from_timestamp(ts.as_second(), 0)?.with_timezone(&Local)
    };
    let result = start.checked_add_signed(delta)?;
    if !supported(result.date_naive()) {
        return None;
    }
    let format = if base == "now" || base.matches(':').count() == 2 {
        "%T"
    } else {
        "%H:%M"
    };
    Some(ResultView::Rows(vec![Answer {
        value: result.format(format).to_string(),
        description: result.format("Local · %F %:z").to_string(),
    }]))
}

fn display(ts: Timestamp, tz: TimeZone, label: &str) -> Answer {
    let z = ts.to_zoned(tz);
    Answer {
        value: z.strftime("%F %T%.f").to_string(),
        description: format!("{label} · {}", z.strftime("%Z %:z")),
    }
}

/// What a conversion query asks for.
enum Reading {
    /// Unix time, to show in UTC and local time.
    Epoch {
        ts: Timestamp,
        millis: bool,
    },
    Moment(Moment),
    /// Clocks changing in the source zone skip or repeat this time.
    Invalid,
}

struct Moment {
    ts: Timestamp,
    /// The source's zone and its name as typed; `None` for `now`.
    origin: Option<(TimeZone, String)>,
    /// The query names a day, or writes its time with seconds.
    dated: bool,
    seconds: bool,
    /// The zone to convert to and its name as typed; `None` for Unix time.
    target: Option<(TimeZone, String)>,
}

fn read(q: &str, now: DateTime<Local>, format: &str) -> Option<Reading> {
    let epoch = q.strip_suffix(" to date").unwrap_or(q);
    let number = epoch.strip_suffix(" ms").unwrap_or(epoch);
    if let Ok(n) = number.parse::<i64>() {
        let digits = number.trim_start_matches('-').len();
        let millis = number != epoch || digits == 13;
        let ts = if millis {
            Timestamp::from_millisecond(n)
        } else if digits == 10 || epoch != q {
            Timestamp::from_second(n)
        } else {
            return None;
        }
        .ok()?;
        return Some(Reading::Epoch { ts, millis });
    }

    let (source, target) = q.split_once(" to ").or_else(|| q.split_once(" in "))?;
    if target.trim().is_empty() {
        return None;
    }
    let current = Timestamp::from_second(now.timestamp()).ok()?;
    let (mut dated, mut seconds) = (false, false);
    let mut origin = None;
    let ts = if source == "now" {
        current
    } else {
        let mut words = source.split_whitespace().peekable();
        let first = words.next()?;
        let date = parse(first, now, format);
        let typed = if date.is_some() {
            words.next_if(|s| clock(s).is_some())
        } else {
            Some(first)
        };
        let time = typed.map_or(Some(NaiveTime::MIN), clock)?;
        dated = date.is_some();
        seconds = typed.is_some_and(|s| s.matches(':').count() == 2);
        let name = words.collect::<Vec<_>>().join(" ");
        let tz = zone(&name)?;
        // Relative days refer to the source city even across midnight.
        let today = current.to_zoned(tz.clone()).date();
        let day = match first {
            "tomorrow" => today.tomorrow().ok()?.to_string(),
            "yesterday" => today.yesterday().ok()?.to_string(),
            "today" => today.to_string(),
            _ => date.map_or_else(|| today.to_string(), |d| d.to_string()),
        };
        let Ok(ts) = instant(&day, time, &tz)? else {
            return Some(Reading::Invalid);
        };
        origin = Some((tz, name));
        ts
    };
    let target = match target {
        "unix" => None,
        name => Some((zone(name)?, name.to_string())),
    };
    Some(Reading::Moment(Moment {
        ts,
        origin,
        dated,
        seconds,
        target,
    }))
}

pub(super) fn convert(q: &str, now: DateTime<Local>, format: &str) -> Option<ResultView> {
    let moment = match read(q, now, format)? {
        Reading::Invalid => return Some(ResultView::InvalidTime),
        Reading::Epoch { ts, .. } => {
            return Some(ResultView::Rows(vec![
                display(ts, TimeZone::UTC, "UTC"),
                display(ts, zone("local")?, "Local"),
            ]));
        }
        Reading::Moment(moment) => moment,
    };
    let first = moment.answer();
    let ts = moment.ts;
    let mut rows = vec![first];
    let Some((_, target)) = moment.target else {
        return Some(ResultView::Rows(rows));
    };
    let from_utc = moment
        .origin
        .as_ref()
        .is_some_and(|(_, name)| name == "utc");
    if let Some((tz, name)) = moment.origin {
        let name = if name.is_empty() { "Local" } else { &name };
        rows.push(display(ts, tz, name));
    }
    if target != "utc" && !from_utc {
        rows.push(display(ts, TimeZone::UTC, "UTC"));
    }
    Some(ResultView::Rows(rows))
}

impl Moment {
    /// The target's row.
    fn answer(&self) -> Answer {
        match &self.target {
            Some((tz, name)) => display(self.ts, tz.clone(), name),
            None => Answer {
                value: self.ts.as_second().to_string(),
                description: "Unix seconds".into(),
            },
        }
    }
}

/// Root's one answer: the target's row, or local time for a timestamp, and
/// both sides as a card shows them.
pub(super) fn conversion(q: &str, now: DateTime<Local>, format: &str) -> Option<Conversion> {
    let local = zone("local")?;
    let moment = match read(q, now, format)? {
        Reading::Invalid => return None,
        Reading::Epoch { ts, millis } => {
            let unit = if millis { "milliseconds" } else { "seconds" };
            let answer = display(ts, local.clone(), "Local");
            let time = if ts.subsec_nanosecond() == 0 {
                "%F %-I:%M:%S %p"
            } else {
                "%F %-I:%M:%S%.3f %p"
            };
            return Some(Conversion {
                shown: ts.to_zoned(local.clone()).strftime(time).to_string(),
                answer,
                from_label: format!("Unix {unit}"),
                to_label: zone_label(ts, &local, ""),
            });
        }
        Reading::Moment(moment) => moment,
    };
    let answer = moment.answer();
    let ts = moment.ts;
    let (from, name) = moment.origin.unwrap_or((local, String::new()));
    let from_label = zone_label(ts, &from, &name);
    let Some((to, name)) = moment.target else {
        return Some(Conversion {
            shown: answer.value.clone(),
            to_label: answer.description.clone(),
            answer,
            from_label,
        });
    };
    let there = ts.to_zoned(to.clone());
    // The day only where the time alone would mislead.
    let day = moment.dated || there.date() != ts.to_zoned(from).date();
    let time = if moment.seconds {
        "%-I:%M:%S %p"
    } else {
        "%-I:%M %p"
    };
    let shown = if day {
        there.strftime(&format!("%F {time}")).to_string()
    } else {
        there.strftime(time).to_string()
    };
    Some(Conversion {
        answer,
        shown,
        from_label,
        to_label: zone_label(ts, &to, &name),
    })
}

/// `Europe/Belgrade (GMT+1 — your time)`, `CET (GMT+1)`, `GMT+5:30`, `UTC`.
fn zone_label(ts: Timestamp, tz: &TimeZone, typed: &str) -> String {
    let minutes = tz.to_offset(ts).seconds() / 60;
    let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
    let sign = if minutes < 0 { '-' } else { '+' };
    let mut offset = format!("GMT{sign}{hours}");
    if rest != 0 {
        offset.push_str(&format!(":{rest:02}"));
    }
    let is_local = matches!(typed, "" | "local");
    let system = is_local || {
        let system = TimeZone::try_system().ok();
        let system = system.as_ref().and_then(TimeZone::iana_name);
        system.is_some() && system == tz.iana_name()
    };
    let name = match tz.iana_name() {
        Some(name) => name.to_string(),
        None if is_local => "Local".into(),
        None if utc_offset(typed).is_some() => return offset,
        None => typed.to_uppercase(),
    };
    match (name.as_str(), system) {
        ("UTC" | "GMT", false) => name,
        (_, true) => format!("{name} ({offset} — your time)"),
        (_, false) => format!("{name} ({offset})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::evaluate;
    use chrono::TimeZone as _;

    fn run(query: &str) -> Option<ResultView> {
        let now = Local.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        evaluate(query, now, "")
    }

    #[test]
    fn local_time_arithmetic() {
        for (query, value, date) in [
            ("now", "12:00:00", "2026-12-16"),
            ("now - 13 hours", "23:00:00", "2026-12-15"),
            ("14:30 + 2h", "16:30", "2026-12-16"),
            ("11:45pm + 30 minutes", "00:15", "2026-12-17"),
            ("12am", "00:00", "2026-12-16"),
            ("00:05:02 - 10m", "23:55:02", "2026-12-15"),
        ] {
            let Some(ResultView::Rows(rows)) = run(query) else {
                panic!("{query}")
            };
            assert_eq!(rows[0].value, value, "{query}");
            assert!(rows[0].description.contains(date), "{query}");
        }
        for query in ["25:00", "now + 4294967295h", "14:30 + 1 year", "now - 2"] {
            assert!(run(query).is_none(), "{query}");
        }
    }

    #[test]
    fn calendar_grid_and_conversions() {
        for (query, expected) in [
            ("today + 30 days", "2027-01-15"),
            ("week 42", "2026-10-12"),
            ("2024-03-31 - 1 month", "2024-02-29"),
            ("2027-01-01 - today", "16 days"),
            ("days until tomorrow", "1 day"),
            ("2026-12-16 15:00 Belgrade to Tokyo", "2026-12-16 23:00:00"),
            (
                "2026-07-01 15:00 Europe/Belgrade to Asia/Tokyo",
                "2026-07-01 22:00:00",
            ),
            ("2026-01-01 10am New York in London", "2026-01-01 15:00:00"),
            ("2026-01-01 11:30pm UTC to Tokyo", "2026-01-02 08:30:00"),
            ("2026-01-01 15:00 Istanbul to UTC", "2026-01-01 12:00:00"),
            (
                "2026-01-01 15:00 Buenos Aires to Tokyo",
                "2026-01-02 03:00:00",
            ),
            ("1700000000", "2023-11-14 22:13:20"),
            ("1700000000000 ms to date", "2023-11-14 22:13:20"),
            ("1700000000123", "2023-11-14 22:13:20.123"),
            ("0 to date", "1970-01-01 00:00:00"),
            ("2027-01-01 UTC to unix", "1798761600"),
        ] {
            let value = match run(query) {
                Some(ResultView::Date(d)) => d.to_string(),
                Some(ResultView::Rows(rows)) => rows[0].value.clone(),
                _ => panic!("{query}"),
            };
            assert_eq!(value, expected, "{query}");
        }
    }

    #[test]
    fn a_card_shows_am_or_pm_however_typed_and_names_both_zones() {
        let now = Local.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        for (query, shown, from, to) in [
            (
                "10pm sarajevo to lisbon",
                "9:00 PM",
                "Europe/Sarajevo (GMT+1",
                "Europe/Lisbon (GMT+0",
            ),
            (
                "22:00 cet to utc+5:30",
                "2026-12-17 2:30 AM",
                "CET (GMT+1",
                "GMT+5:30",
            ),
            (
                "2026-07-01 3:15pm utc to new york",
                "2026-07-01 11:15 AM",
                "UTC",
                "America/New_York (GMT-4",
            ),
            ("12:00:05 gmt to utc", "12:00:05 PM", "GMT", "UTC"),
            ("12am gmt to utc", "12:00 AM", "GMT", "UTC"),
            (
                "2027-01-01 utc to unix",
                "1798761600",
                "UTC",
                "Unix seconds",
            ),
        ] {
            let found = conversion(query, now, "").unwrap();
            assert_eq!(found.shown, shown, "{query}");
            assert!(found.from_label.starts_with(from), "{}", found.from_label);
            assert!(found.to_label.starts_with(to), "{}", found.to_label);
        }
        let noon = chrono::Utc
            .with_ymd_and_hms(2026, 12, 16, 11, 14, 0)
            .unwrap();
        for (query, half) in [("now in dallas", "5:14 AM"), ("now to tokyo", "8:14 PM")] {
            let found = conversion(query, noon.with_timezone(&Local), "").unwrap();
            assert!(found.shown.ends_with(half), "{query}: {}", found.shown);
        }
        let epoch = conversion("0 to date", now, "").unwrap();
        assert_eq!(epoch.from_label, "Unix seconds");
        assert!(epoch.shown.ends_with('M'), "{}", epoch.shown);
        let millis = conversion("1700000000123 to date", now, "").unwrap();
        assert!(millis.shown.contains(":20.123 "), "{}", millis.shown);
        for query in ["now to utc", "3pm to utc", "3pm local to utc"] {
            let label = conversion(query, now, "").unwrap().from_label;
            assert!(label.ends_with(" — your time)"), "{query}: {label}");
        }
    }

    #[test]
    fn cities_without_a_zone_of_their_own_are_known() {
        for (query, zone) in [
            ("3am belgrade to ny", "America/New_York ("),
            ("4:30pm belgrade to fort worth", "America/Chicago ("),
            ("3am to st. louis", "America/Chicago ("),
            ("3am to saint louis", "America/Chicago ("),
            ("3am to novi sad", "Europe/Belgrade ("),
            ("3am to köln", "Europe/Berlin ("),
            ("3am to cologne", "Europe/Berlin ("),
            ("3am to nis", "Europe/Belgrade ("),
            ("3am to lucerne", "Europe/Zurich ("),
            ("3am to cluj-napoca", "Europe/Bucharest ("),
            // The largest of that name.
            ("3am to birmingham", "Europe/London ("),
            ("3am to portland", "America/Los_Angeles ("),
            // The timezone database's own come first.
            ("3am to london", "Europe/London ("),
        ] {
            let now = Local.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
            let label = conversion(query, now, "").map(|found| found.to_label);
            let label = label.unwrap_or_default();
            assert!(label.starts_with(zone), "{query}: {label}");
        }
        for name in [
            "", " ", "|", "ny|nyc", "nowhere", "date", "ist", "bst", "cst",
        ] {
            assert!(city(name).is_none(), "{name:?}");
        }
    }

    #[test]
    fn every_city_can_be_typed_and_has_a_known_zone() {
        for line in CITIES.lines() {
            let (zone, cities) = line.split_once('|').unwrap();
            assert!(TimeZone::get(zone).is_ok(), "{zone}");
            for city in cities.trim_end_matches('|').split('|') {
                assert_eq!(city_key(city), city, "{zone}");
            }
        }
    }

    #[test]
    fn abbreviations_and_utc_offsets_are_fixed() {
        for rule in ABBREVIATIONS {
            assert!(TimeZone::posix(rule).is_ok(), "{rule}");
        }
        for (query, value, zone) in [
            (
                "2026-01-01 15:00 GMT to CET",
                "2026-01-01 16:00:00",
                "CET +01:00",
            ),
            (
                "2026-07-01 15:00 GMT to CET",
                "2026-07-01 16:00:00",
                "CET +01:00",
            ),
            (
                "2026-07-01 15:00 GMT to CEST",
                "2026-07-01 17:00:00",
                "CEST +02:00",
            ),
            (
                "2026-01-01 9am PST in Tokyo",
                "2026-01-02 02:00:00",
                "JST +09:00",
            ),
            (
                "2026-01-01 12:00 UTC to ACST",
                "2026-01-01 21:30:00",
                "ACST +09:30",
            ),
            (
                "2026-01-01 12:00 UTC to EST",
                "2026-01-01 07:00:00",
                "EST -05:00",
            ),
            (
                "2026-01-01 12:00 CET to UTC+5:30",
                "2026-01-01 16:30:00",
                "· UTC +05:30",
            ),
            (
                "2026-01-01 12:00 GMT-3 to UTC",
                "2026-01-01 15:00:00",
                "UTC +00:00",
            ),
            (
                "2026-01-01 12:00 UTC +2 to GMT",
                "2026-01-01 10:00:00",
                "GMT +00:00",
            ),
        ] {
            let Some(ResultView::Rows(rows)) = run(query) else {
                panic!("{query}")
            };
            assert_eq!(rows[0].value, value, "{query}");
            let description = &rows[0].description;
            assert!(description.ends_with(zone), "{query}: {description}");
        }
    }

    #[test]
    fn only_skipped_and_repeated_times_are_rejected() {
        let tz = TimeZone::get("Europe/Belgrade").unwrap();
        for (day, time, utc) in [
            ("2026-03-29", "01:59", Some("00:59")),
            ("2026-03-29", "02:00", None),
            ("2026-03-29", "03:00", Some("01:00")),
            ("2026-10-25", "01:59", Some("23:59")),
            ("2026-10-25", "02:00", None),
            ("2026-10-25", "03:00", Some("02:00")),
        ] {
            let found = instant(day, clock(time).unwrap(), &tz).unwrap().ok();
            let found = found.map(|ts| ts.strftime("%H:%M").to_string());
            assert_eq!(found.as_deref(), utc, "{day} {time}");
        }
    }

    #[test]
    fn aliases_have_the_same_rules() {
        let zone = |id| TimeZone::get(id).unwrap();
        let istanbul = zone("Europe/Istanbul");
        assert!(same_rules(&istanbul, &zone("Asia/Istanbul")));
        assert!(!same_rules(&istanbul, &zone("Europe/Moscow")));
    }

    #[test]
    fn reject_uncertain_times_and_invalid_inputs() {
        for query in [
            "2026-03-29 02:30 Belgrade to UTC",
            "2026-10-25 02:30 Belgrade to UTC",
        ] {
            assert!(
                matches!(run(query), Some(ResultView::InvalidTime)),
                "{query}"
            );
        }
        for query in [
            "now in CST",
            "now in IST",
            "now in BST",
            "now in UTC+15",
            "now in UTC+5:3",
            "now in UTC+é",
            "now in GMT+",
            "now in nowhere",
            "week 54",
            "today + 4294967295 years",
            "9999-12-31 + 1 day",
            "25:00 UTC to Tokyo",
        ] {
            assert!(run(query).is_none(), "{query}");
        }
    }
}
