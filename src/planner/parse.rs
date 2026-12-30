//! What is typed as an item: when, and what. The day and the time are read
//! from either end of the text, in any order, and the rest is the title:
//! `friday 14:00 send invoice`, `call dentist tomorrow 9am`, `buy milk`,
//! `every monday 10am standup`.

use super::Repeat;
use crate::calendar;
use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeDelta, Timelike, Weekday};

/// The most words that name a day or a time: `on Thu, Dec 31, 2026`.
const MOST_WORDS: usize = 5;
/// And a repeat with a time: `every mon, wed and fri at 5 pm`.
const MOST_REPEAT_WORDS: usize = 8;

/// An item as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub title: String,
    /// The first one, when it repeats.
    pub day: NaiveDate,
    /// A reminder's; a note has none.
    pub time: Option<NaiveTime>,
    pub repeat: Option<Repeat>,
    /// The text names the day; else it is the one selected, or the day after
    /// for a time of today that has passed.
    pub day_named: bool,
    /// Unix seconds, for a time counted from now (`in 20m`): when the clocks
    /// are set back they show it twice.
    pub exactly: Option<i64>,
}

impl Draft {
    /// Whether the title says anything: a mistyped date (`2026-02-30`) does
    /// not, nor does a time whose title is still to be typed.
    pub fn is_complete(&self) -> bool {
        has_words(&self.title)
    }

    /// The draft as text that reads back as itself. The day comes before the
    /// title, so that nothing in the title is taken for one.
    pub fn line(&self) -> String {
        let first = self.title.split(' ').next();
        // `09:00 PM sync` would be in the evening.
        let half = first.is_some_and(|word| is_half(bare(word)));
        self.when_line(&self.day.to_string(), half) + " " + &self.title
    }

    /// When it is, as text to change, with the day in `format` if that is
    /// read back as the same.
    pub fn when_text(&self, day: &str, format: &str, now: DateTime<Local>) -> String {
        let text = self.when_line(day, false);
        let same = |d: &Draft| (d.day, d.time, d.repeat) == (self.day, self.time, self.repeat);
        match parse_when(&text, self.day, now, format) {
            Some(read) if same(&read) => text,
            _ => self.when_line(&self.day.to_string(), false),
        }
    }

    fn when_line(&self, day: &str, half: bool) -> String {
        let mut line = match self.repeat {
            Some(repeat) => format!("{repeat} from {day}"),
            None => day.to_string(),
        };
        if let Some(time) = self.time {
            line.push_str(&match () {
                _ if time.second() != 0 => time.format(" %H:%M:%S").to_string(),
                _ if half => time.format(" %I:%M%P").to_string(),
                _ => time.format(" %H:%M").to_string(),
            });
        }
        line
    }
}

/// Reads `text` as only a day, a time or a repeat, like `parse`; without a
/// title.
pub fn parse_when(
    text: &str,
    selected: NaiveDate,
    now: DateTime<Local>,
    format: &str,
) -> Option<Draft> {
    parse(text, selected, now, format).filter(|draft| draft.title.is_empty())
}

fn has_words(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && !c.is_ascii_digit() && !c.is_ascii_punctuation())
}

/// Reads `text` as an item for the `selected` day, unless it names another.
/// `format` is the configured date format. `None` when there is neither a
/// day, a time nor a word in it.
pub fn parse(text: &str, selected: NaiveDate, now: DateTime<Local>, format: &str) -> Option<Draft> {
    let mut words: &[&str] = &text.split_whitespace().collect::<Vec<_>>();
    let mut when = When {
        now,
        format,
        day: None,
        time: None,
        repeat: None,
        weekday: false,
        exactly: None,
    };
    loop {
        words = without_separators(words);
        match when.longest(words.len(), |n| &words[..n]) {
            0 => break,
            used => words = &words[used..],
        }
    }
    loop {
        words = without_separators(words);
        match when.longest(words.len(), |n| &words[words.len() - n..]) {
            0 => break,
            used => words = &words[..words.len() - used],
        }
    }
    let title = words.join(" ");
    let nothing = when.day.is_none() && when.time.is_none() && when.repeat.is_none();
    if nothing && !has_words(&title) {
        return None;
    }
    let mut day = when.day.unwrap_or(selected);
    if let Some(repeat) = when.repeat {
        day = repeat.next(day, day)?;
    }
    let passed = |time| day.and_time(time) <= now.naive_local();
    if day == now.date_naive() && when.time.is_some_and(passed) {
        let later = |days| day.checked_add_signed(TimeDelta::days(days));
        day = match (when.day, when.repeat) {
            // These count from their first day, which has to stay.
            (None, Some(Repeat::Monthly | Repeat::Yearly)) => day,
            (None, Some(repeat)) => repeat.next(day, later(1)?)?,
            (None, None) => later(1)?,
            (Some(_), None) if when.weekday => later(7)?,
            (Some(_), _) => day,
        };
    }
    Some(Draft {
        title,
        day,
        time: when.time,
        repeat: when.repeat,
        day_named: when.day.is_some(),
        exactly: when.exactly.filter(|_| when.repeat.is_none()),
    })
}

/// `9am - call mum`: what is only punctuation at the ends is not the title's.
fn without_separators<'a>(mut words: &'a [&'a str]) -> &'a [&'a str] {
    let separates = |word: &str| word.chars().all(|c| "-–—:,;".contains(c));
    while let [first, rest @ ..] = words
        && separates(first)
    {
        words = rest;
    }
    while let [rest @ .., last] = words
        && separates(last)
    {
        words = rest;
    }
    words
}

/// The day, the time and the repeat found so far.
struct When<'a> {
    now: DateTime<Local>,
    format: &'a str,
    day: Option<NaiveDate>,
    time: Option<NaiveTime>,
    repeat: Option<Repeat>,
    /// The day is a weekday's name, which means the next one.
    weekday: bool,
    exactly: Option<i64>,
}

impl When<'_> {
    /// Reads the most words of `part` that name a day, a time or a repeat,
    /// out of `count`; how many, 0 for none.
    fn longest<'a>(&mut self, count: usize, part: impl Fn(usize) -> &'a [&'a str]) -> usize {
        if self.day.is_some() && self.time.is_some() && self.repeat.is_some() {
            return 0;
        }
        (1..=count.min(MOST_REPEAT_WORDS))
            .rev()
            .find(|&n| match part(n) {
                [every, rest @ ..] if every.eq_ignore_ascii_case("every") => self.read_repeat(rest),
                words => n <= MOST_WORDS && self.read(words),
            })
            .unwrap_or(0)
    }

    /// Whether `words` after `every` are a repeat, with a time or without. A
    /// time is read along, or `every sun 5pm` from its end would be a Sunday.
    fn read_repeat(&mut self, words: &[&str]) -> bool {
        if self.repeat.is_some() {
            return false;
        }
        for (i, _) in words.iter().enumerate().rev() {
            let (days, at) = words.split_at(i + 1);
            let at = match at {
                [] => None,
                at if self.time.is_none() => match time(at) {
                    Some(time) => Some(time),
                    None => continue,
                },
                _ => return false,
            };
            if let Some(repeat) = Repeat::read(days) {
                (self.repeat, self.time) = (Some(repeat), self.time.or(at));
                return true;
            }
        }
        false
    }

    /// Whether all of `words` are a day or a time still missing.
    fn read(&mut self, words: &[&str]) -> bool {
        if self.time.is_none()
            && let Some(time) = time(words)
        {
            self.time = Some(time);
            return true;
        }
        if self.day.is_some() {
            return false;
        }
        let words = after("from", after("on", words));
        // A short name is one only before its time: `sun cream` is no Sunday.
        // `next` is read along, or it would be left in the title.
        let named = after("next", words);
        if self.time.is_none()
            && let [name, rest @ ..] = named
            && let (Ok(name), Some(time)) = (bare(name).parse::<Weekday>(), time(rest))
        {
            let today = self.now.date_naive();
            self.day = match named.len() == words.len() {
                true => calendar::upcoming(name, today),
                false => calendar::in_next_week(name, today),
            };
            (self.time, self.weekday) = (Some(time), true);
            return self.day.is_some();
        }
        let text = words.join(" ");
        let text = bare(&text);
        if text.is_empty() {
            return false;
        }
        if let Some(at) = calendar::relative_time(text, self.now) {
            // `20 minutes ago` is nothing to be reminded of.
            if self.time.is_some() || at <= self.now {
                return false;
            }
            self.day = Some(at.date_naive());
            self.time = at.time().with_nanosecond(0);
            self.exactly = Some(at.timestamp());
            return true;
        }
        self.day = calendar::parse(text, self.now, self.format);
        self.weekday = text.parse::<Weekday>().is_ok();
        self.day.is_some()
    }
}

/// `9am`, `9 am`, `at 14:30`.
fn time(words: &[&str]) -> Option<NaiveTime> {
    let text = match after("at", words) {
        [time] => bare(time).to_ascii_lowercase(),
        [time, half] => {
            let half = bare(half);
            is_half(half).then(|| format!("{time}{half}").to_ascii_lowercase())?
        }
        _ => return None,
    };
    // `1:1 with Ana` is no time.
    let minutes = text.split(':').nth(1);
    if minutes.is_some_and(|m| !m.as_bytes().get(1).is_some_and(u8::is_ascii_digit)) {
        return None;
    }
    calendar::clock(&text)
}

fn is_half(word: &str) -> bool {
    word.eq_ignore_ascii_case("am") || word.eq_ignore_ascii_case("pm")
}

/// `words` without `first` in front, when more follow it.
fn after<'a>(first: &str, words: &'a [&'a str]) -> &'a [&'a str] {
    match words {
        [word, rest @ ..] if !rest.is_empty() && word.eq_ignore_ascii_case(first) => rest,
        _ => words,
    }
}

/// `friday:` and `tomorrow,` without the punctuation.
fn bare(text: &str) -> &str {
    text.trim_end_matches([',', ':', ';'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Wednesday, December 30, 2026, 10:00:40.
    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 30, 10, 0, 40).unwrap()
    }

    fn read(text: &str) -> Option<Draft> {
        parse(text, now().date_naive(), now(), "%d. %B %Y.")
    }

    /// The day, the time and the title, as `12-31 09:00 title`.
    fn shown(text: &str) -> String {
        let draft = read(text).unwrap_or_else(|| panic!("{text}"));
        let time = draft.time.map(|t| t.format("%H:%M ").to_string());
        let repeat = draft.repeat.map(|r| format!("{r}: "));
        format!(
            "{} {}{}{}",
            draft.day.format("%m-%d"),
            time.unwrap_or_default(),
            repeat.unwrap_or_default(),
            draft.title
        )
    }

    #[test]
    fn the_day_and_the_time_are_read_from_either_end() {
        for (text, expected) in [
            ("buy milk", "12-30 buy milk"),
            ("Look into GPUI issue", "12-30 Look into GPUI issue"),
            ("14:00 call dentist", "12-30 14:00 call dentist"),
            ("call dentist 14:00", "12-30 14:00 call dentist"),
            ("tomorrow 9am Call Ana", "12-31 09:00 Call Ana"),
            ("9am tomorrow Call Ana", "12-31 09:00 Call Ana"),
            ("Call Ana tomorrow at 9 AM", "12-31 09:00 Call Ana"),
            ("tomorrow call Ana 9am", "12-31 09:00 call Ana"),
            ("9:30 pm call Ana on friday", "01-01 21:30 call Ana"),
            ("Friday 14:00: send invoice", "01-01 14:00 send invoice"),
            ("friday, 2pm - send invoice", "01-01 14:00 send invoice"),
            ("next friday lunch", "01-08 lunch"),
            ("call next friday at 9am", "01-08 09:00 call"),
            ("next friday, 9 am call", "01-08 09:00 call"),
            ("call on next fri 9am", "01-08 09:00 call"),
            ("what is next 9am", "12-31 09:00 what is next"),
            ("31 dec party", "12-31 party"),
            ("party on 31. December 2026. at 20:00", "12-31 20:00 party"),
            ("2027-01-04 dentist", "01-04 dentist"),
            ("in 3 days 9am pay rent", "01-02 09:00 pay rent"),
            ("pay rent in 2w", "01-13 pay rent"),
            ("in 20m check oven", "12-30 10:20 check oven"),
            ("check oven in 2 hours", "12-30 12:00 check oven"),
            ("in 20h check oven", "12-31 06:00 check oven"),
            ("fri 9am standup", "01-01 09:00 standup"),
            ("standup fri at 9am", "01-01 09:00 standup"),
        ] {
            assert_eq!(shown(text), expected, "{text}");
        }
    }

    #[test]
    fn repeats_are_read_with_their_first_day() {
        for (text, expected) in [
            (
                "every monday 10am standup",
                "01-04 10:00 every monday: standup",
            ),
            (
                "standup every monday at 10 am",
                "01-04 10:00 every monday: standup",
            ),
            ("standup every sun 5pm", "01-03 17:00 every sunday: standup"),
            (
                "11am standup every mon, wed and fri",
                "12-30 11:00 every monday, wednesday and friday: standup",
            ),
            ("every day 9am stretch", "12-31 09:00 every day: stretch"),
            (
                "every weekday 11am standup",
                "12-30 11:00 every weekday: standup",
            ),
            (
                "every wednesday 9am call",
                "01-06 09:00 every wednesday: call",
            ),
            ("every month pay rent", "12-30 every month: pay rent"),
            // From today, which gives the later ones their day.
            (
                "every month 9am pay rent",
                "12-30 09:00 every month: pay rent",
            ),
            (
                "every month from 31.1. pay rent",
                "01-31 every month: pay rent",
            ),
            (
                "Ana's birthday 24 dec every year",
                "12-24 every year: Ana's birthday",
            ),
            ("every other day", "12-30 every other day"),
            ("every end has a start", "12-30 every end has a start"),
        ] {
            assert_eq!(shown(text), expected, "{text}");
        }
    }

    #[test]
    fn a_title_keeps_what_only_looks_like_a_time() {
        for (text, expected) in [
            ("sun cream", "12-30 sun cream"),
            ("sat nav update", "12-30 sat nav update"),
            ("1:1 with Ana tomorrow 9am", "12-31 09:00 1:1 with Ana"),
            ("11am 1:1 with Ana", "12-30 11:00 1:1 with Ana"),
            ("9 lives", "12-30 9 lives"),
            ("11am PM sync", "12-30 11:00 PM sync"),
            ("read 3.5 chapters", "12-30 read 3.5 chapters"),
            ("week 42 review", "12-30 week 42 review"),
            ("meet Ana in Tokyo", "12-30 meet Ana in Tokyo"),
            ("tomorrow monday plan", "12-31 monday plan"),
            (
                "called Ana 20 minutes ago",
                "12-30 called Ana 20 minutes ago",
            ),
        ] {
            assert_eq!(shown(text), expected, "{text}");
        }
    }

    #[test]
    fn a_time_that_has_passed_is_the_next_one_unless_the_day_is_given() {
        for (text, expected) in [
            ("9am call", "12-31 09:00 call"),
            ("10:00 call", "12-31 10:00 call"),
            ("10:01 call", "12-30 10:01 call"),
            ("wednesday 9am call", "01-06 09:00 call"),
            ("wed 9am call", "01-06 09:00 call"),
            ("wednesday 11am call", "12-30 11:00 call"),
            ("today 9am call", "12-30 09:00 call"),
        ] {
            assert_eq!(shown(text), expected, "{text}");
        }
        // The day selected in the calendar.
        let day = NaiveDate::from_ymd_opt(2027, 1, 18).unwrap();
        let draft = parse("9am call", day, now(), "").unwrap();
        assert_eq!((draft.day, draft.day_named), (day, false));
        let draft = parse("today call", day, now(), "").unwrap();
        assert_eq!((draft.day, draft.day_named), (now().date_naive(), true));
    }

    #[test]
    fn a_draft_is_complete_once_it_says_something() {
        for text in ["", "  ", "2026-02-30", "9", "14:3", "- 5", "..."] {
            assert_eq!(read(text), None, "{text}");
        }
        for text in ["9am", "tomorrow", "tomorrow 9", "fri 9am", "friday 9am -"] {
            assert!(!read(text).unwrap().is_complete(), "{text}");
        }
        for text in ["9am x", "tomorrow 🎂", "позови Ану"] {
            assert!(read(text).unwrap().is_complete(), "{text}");
        }
    }

    /// Every text of up to three of these words, among them all the parts a
    /// day or a time can have.
    #[test]
    fn when_is_told_as_the_dates_are_written() {
        for (text, format, day, expected) in [
            (
                "2027-01-04 14:00 a",
                "%-d. %B %Y.",
                "4. January 2027.",
                "4. January 2027. 14:00",
            ),
            ("2027-01-04 a", "%F", "2027-01-04", "2027-01-04"),
            (
                "every monday from 2027-01-04 9:30 a",
                "%-d. %B %Y.",
                "4. January 2027.",
                "every monday from 4. January 2027. 09:30",
            ),
            // Without the year, or as another day, it is not read as the same.
            ("2028-01-04 a", "%-d %b", "4 Jan", "2028-01-04"),
            ("2027-01-04 a", "", "", "2027-01-04"),
        ] {
            let when = read(text).unwrap().when_text(day, format, now());
            assert_eq!(when, expected, "{text}");
        }
        let when = |text| parse_when(text, now().date_naive(), now(), "");
        assert!(when("4 jan 2027 9am").is_some());
        assert!(when("4 jan 2027 9am call").is_none() && when(" ").is_none());
    }

    #[test]
    fn a_line_reads_back_as_its_draft() {
        const WORDS: &[&str] = &[
            "call", "-", "on", "at", "in", "9", "9am", "pm", "14:30", "sun", "friday", "next",
            "tomorrow", "20m", "3", "days", "31", "dec", "2027", "24.12.", "friday:", "ago",
            "every", "week", "from", "and", "am:",
        ];
        let mut texts = vec![String::new()];
        for _ in 0..3 {
            texts = texts
                .iter()
                .flat_map(|text| WORDS.iter().map(move |word| format!("{text} {word}")))
                .collect();
            for text in &texts {
                let Some(draft) = read(text).filter(Draft::is_complete) else {
                    continue;
                };
                let again = read(&draft.line()).unwrap();
                let draft = Draft {
                    day_named: true,
                    exactly: None,
                    ..draft
                };
                assert_eq!(again, draft, "{text} as {}", draft.line());
            }
        }
    }
}
