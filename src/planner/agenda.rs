//! What is still to do: for the `rem:` view and `rn query reminders`.

use super::due::local_day;
use super::{Item, Planner, Texts};
use crate::calendar;
use crate::markdown::source::plain;
use crate::rank::{self, Fit, Ranker, words_start};
use chrono::{Datelike, NaiveDate, NaiveTime, TimeDelta};
use std::cmp::Reverse;

/// For how many days a reminder that was not ticked off is still listed.
const OVERDUE_DAYS: i64 = 7;
/// So many characters of a line of details are more than fit in a row.
const MOST_SHOWN: usize = 160;
/// And so many before what a search found leave that in sight.
const MOST_BEFORE: usize = 24;

/// An item on the day it is to be done; a repeat only on the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed<'a> {
    pub item: &'a Item,
    pub day: NaiveDate,
    pub overdue: bool,
    /// The search found it by its details, not by its title.
    in_details: bool,
}

/// A `Listed` without its item, by which a long list is told a page at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub id: i64,
    pub day: NaiveDate,
    in_details: bool,
}

impl Planner {
    /// What is at `place`, if it is still there.
    pub fn listed(&self, place: Place) -> Option<Listed<'_>> {
        let listed = Listed::on(self.get(place.id)?, place.day);
        Some(Listed {
            in_details: place.in_details,
            ..listed
        })
    }
}

/// What of `items`, with their `texts`, is overdue at `now`, then what is to
/// come, each by time. Only those that `query` finds, unless it is blank. The
/// error says why the texts cannot be searched.
pub fn agenda<'a>(
    items: &'a [Item],
    texts: &Texts,
    query: &str,
    now: i64,
    ranker: &mut Ranker,
) -> Result<Vec<Listed<'a>>, String> {
    let listed = open(items, now);
    let found = matching(&listed, texts, query, ranker)?.into_iter();
    Ok(found.map(|(l, _)| l).collect())
}

/// `agenda` for a blank query.
fn open(items: &[Item], now: i64) -> Vec<Listed<'_>> {
    let mut listed: Vec<Listed> = items
        .iter()
        .filter_map(|item| {
            let day = item.open_day(now)?;
            let overdue = item.at(day).is_some_and(|at| at <= now);
            Some(Listed {
                overdue,
                ..Listed::on(item, day)
            })
        })
        .collect();
    listed.sort_by_key(|l| (!l.overdue, l.day, l.item.time.is_none(), l.item.time));
    listed
}

/// How well a title matches, if it does.
type Title = Option<(Fit, u32)>;

/// Those of `listed` that `query` finds, in their order, with how well their
/// titles match, if they do; all for a blank one.
fn matching<'a>(
    listed: &[Listed<'a>],
    texts: &Texts,
    query: &str,
    ranker: &mut Ranker,
) -> Result<Vec<(Listed<'a>, Title)>, String> {
    if query.trim().is_empty() {
        return Ok(listed.iter().map(|l| (*l, None)).collect());
    }
    let stored = texts.with_words(query)?;
    // The store may not have yet what was changed here.
    let in_text = |l: &Listed| match &l.item.details {
        Some(details) => words_start(details, query).is_some(),
        None => stored.binary_search(&l.item.id).is_ok(),
    };
    let found = ranker.find(listed, query, in_text).into_iter();
    let listed = |i: usize, in_details| Listed {
        in_details,
        ..listed[i]
    };
    Ok(found
        .map(|(i, title)| (listed(i, title.is_none()), title))
        .collect())
}

/// Those of all `items` that `query` finds, past and done too: the best titles
/// first, then those found by their details, and of the same the one edited
/// last. For a blank query what `agenda` lists, then the others, the latest
/// first. A repeat is on its next day, or on its first if it has none.
pub fn search<'a>(
    items: &'a [Item],
    texts: &Texts,
    query: &str,
    now: i64,
    ranker: &mut Ranker,
) -> Result<Vec<Listed<'a>>, String> {
    let mut listed = open(items, now);
    let others = items.iter().filter(|item| item.open_day(now).is_none());
    let mut others: Vec<Listed> = others.map(|item| Listed::on(item, item.day)).collect();
    others.sort_by_key(|l| Reverse((l.day, l.item.time)));
    listed.append(&mut others);
    if query.trim().is_empty() {
        return Ok(listed);
    }
    let mut found = matching(&listed, texts, query, ranker)?;
    found.sort_by_key(|(l, title)| Reverse((*title, l.item.edited_at)));
    Ok(found.into_iter().map(|(l, _)| l).collect())
}

impl<'a> Listed<'a> {
    pub fn on(item: &'a Item, day: NaiveDate) -> Self {
        Self {
            item,
            day,
            overdue: false,
            in_details: false,
        }
    }

    pub fn place(&self) -> Place {
        Place {
            id: self.item.id,
            day: self.day,
            in_details: self.in_details,
        }
    }
}

impl Listed<'_> {
    /// `Today 14:00`, `Mon 4 Jan`.
    pub fn when(&self) -> String {
        self.when_with(|day| when(day, None))
    }

    /// As `when`, with other days than the next two as `date` writes them.
    pub fn when_with(&self, date: impl Fn(NaiveDate) -> String) -> String {
        self.item.when_with(self.day, date)
    }
}

impl Listed<'_> {
    /// More about it, in so many `lines`: until when it is put off, how it
    /// repeats, and how its details start, or go on where `query` found it.
    pub fn about(&self, texts: &Texts, query: &str, now: i64, lines: usize) -> String {
        let details = texts.of(self.item).unwrap_or_default();
        let found = self.in_details.then(|| words_start(&details, query));
        let details = match found.flatten() {
            Some(at) => around(&details, at, lines),
            None => first_lines(&details, lines),
        };
        self.item.about_with(self.day, now, details)
    }
}

/// The first `count` lines of `text` that are not blank, as `shown`.
fn first_lines(text: &str, count: usize) -> String {
    let lines = text.lines().map(shown).filter(|line| !line.is_empty());
    lines.take(count).collect::<Vec<_>>().join("\n")
}

/// The line of `text` with what is `at`, from a few words before it on, and
/// those after it: `count` in all.
fn around(text: &str, at: usize, count: usize) -> String {
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let before = &text[start..at];
    let Some((cut, _)) = before.char_indices().rev().nth(MOST_BEFORE) else {
        return first_lines(&text[start..], count);
    };
    let word = before[cut..]
        .find(' ')
        .map_or(before.len(), |n| cut + n + 1);
    format!("…{}", first_lines(&text[start + word..], count))
}

/// The first line of `text` without markup, and no more of it than a row can
/// show.
fn shown(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let end = line.char_indices().nth(MOST_SHOWN);
    plain(&line[..end.map_or(line.len(), |(end, _)| end)])
}

impl rank::Item for Listed<'_> {
    fn name(&self) -> &str {
        &self.item.title
    }

    fn haystack(&self) -> &str {
        ""
    }
}

/// `Thu 31 Dec 09:00`: short, to fit beside the month.
pub fn when(day: NaiveDate, time: Option<NaiveTime>) -> String {
    let mut text = day.format("%a %-d %b").to_string();
    if day.year() != calendar::today().year() {
        text += &format!(" {}", day.year());
    }
    if let Some(time) = time {
        text += &time.format(" %H:%M").to_string();
    }
    text
}

impl Item {
    /// The day it is still to be done on: one not ticked off, from today on or
    /// put off, or that of a reminder overdue for a few days at most.
    fn open_day(&self, now: i64) -> Option<NaiveDate> {
        let shown = self.shown_day();
        if self.snoozed(shown, now).is_some() {
            return Some(shown);
        }
        let today = local_day(now)?;
        let Some(repeat) = self.repeat else {
            let overdue = self.time.map_or(0, |_| OVERDUE_DAYS);
            let from = today.checked_sub_signed(TimeDelta::days(overdue))?;
            return (!self.done && self.day >= from).then_some(self.day);
        };
        let mut from = today;
        loop {
            let day = repeat.next(self.day, from)?;
            let past = self.at(day).is_some_and(|at| at <= now);
            if !past && !self.days.contains_key(&day) {
                return Some(day);
            }
            from = day.succ_opt()?;
        }
    }

    /// As `Listed::when_with`, for `day`.
    pub fn when_with(&self, day: NaiveDate, date: impl Fn(NaiveDate) -> String) -> String {
        let day = match (day - calendar::today()).num_days() {
            0 => "Today".into(),
            1 => "Tomorrow".into(),
            _ => date(day),
        };
        match self.time {
            Some(time) => format!("{day} {}", time.format("%H:%M")),
            None => day,
        }
    }

    fn about_with(&self, day: NaiveDate, now: i64, details: String) -> String {
        let snoozed = self
            .snoozed(day, now)
            .map(|until| until.format("snoozed until %H:%M").to_string());
        let repeat = self.repeat.map(|repeat| repeat.to_string());
        let details = Some(details).filter(|details| !details.is_empty());
        let about: Vec<String> = [snoozed, repeat, details].into_iter().flatten().collect();
        about.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{Planner, parse};
    use chrono::{DateTime, Local, TimeZone};

    /// On Wednesday, December 30, 2026.
    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        let at = Local.with_ymd_and_hms(2026, 12, 30, hour, minute, 0);
        at.unwrap()
    }

    /// Item ids count from 1.
    fn planner(texts: &[&str]) -> Planner {
        let (mut planner, now) = (Planner::in_memory(), at(10, 0));
        for text in texts {
            let draft = parse(text, now.date_naive(), now, "").unwrap();
            planner.add(draft, now.timestamp());
        }
        planner
    }

    /// `28 call!`: the day and the title, `!` when it is overdue.
    fn listed(planner: &Planner, query: &str, now: DateTime<Local>) -> Vec<String> {
        let mut ranker = Ranker::default();
        let listed = agenda(
            planner.items(),
            planner.texts(),
            query,
            now.timestamp(),
            &mut ranker,
        )
        .unwrap();
        let text = |l: &Listed| {
            let overdue = if l.overdue { "!" } else { "" };
            format!("{} {}{overdue}", l.day.format("%-d"), l.item.title)
        };
        listed.iter().map(text).collect()
    }

    #[test]
    fn what_is_overdue_comes_before_what_is_to_come() {
        let mut planner = planner(&[
            "2027-01-04 rent",
            "today buy milk",
            "today 14:00 call",
            "yesterday note past",
            "2026-12-23 9:00 week old",
            "2026-12-22 9:00 older",
            "today 9:00 report",
            "every day 9:30 standup",
            "every wednesday water plants",
            "every friday 8:00 bins",
        ]);
        let all = [
            "23 week old!",
            "30 report!",
            "30 call",
            "30 buy milk",
            "30 water plants",
            "31 standup",
            "1 bins",
            "4 rent",
        ];
        assert_eq!(listed(&planner, " ", at(10, 0)), all);
        // Ticked off or left out, a repeat is listed on the next day it has.
        let day = |text: &str| text.parse().unwrap();
        planner.set_done(7, day("2026-12-30"), true);
        planner.set_done(5, day("2026-12-23"), true);
        planner.set_done(9, day("2026-12-30"), true);
        planner.skip(8, day("2026-12-31"));
        let left = [
            "30 call!",
            "30 buy milk",
            "1 bins",
            "1 standup",
            "4 rent",
            "6 water plants",
        ];
        assert_eq!(listed(&planner, "", at(14, 0)), left);
    }

    #[test]
    fn a_repeat_put_off_stays_on_its_day() {
        let mut planner = planner(&["every day 14:00 stretch"]);
        planner.shown(planner.due(at(14, 0).timestamp())[0]);
        assert_eq!(listed(&planner, "", at(14, 1)), ["31 stretch"]);
        planner.snooze(1, at(15, 0).timestamp());
        assert_eq!(listed(&planner, "", at(14, 1)), ["30 stretch!"]);
        assert_eq!(listed(&planner, "", at(15, 0)), ["31 stretch"]);
    }

    #[test]
    fn a_query_finds_titles_and_details_by_time() {
        let mut planner = planner(&["friday call Marko", "14:00 invoice", "today buy milk"]);
        planner.set_details(2, "Ask Ana first\nand call the bank");
        let found = |query| listed(&planner, query, at(10, 0));
        assert_eq!(found("call"), ["30 invoice", "1 call Marko"]);
        assert_eq!(found("milk"), ["30 buy milk"]);
        assert!(found("dentist").is_empty());
        let about = |planner: &Planner, lines| {
            let listed = Listed::on(planner.get(2).unwrap(), at(10, 0).date_naive());
            listed.about(planner.texts(), "", at(10, 0).timestamp(), lines)
        };
        assert_eq!(about(&planner, 1), "Ask Ana first");
        assert_eq!(about(&planner, 2), "Ask Ana first\nand call the bank");
        planner.set_details(2, &"č".repeat(1000));
        assert_eq!(about(&planner, 1), "č".repeat(MOST_SHOWN));
    }

    #[test]
    fn a_search_lists_the_best_titles_first_then_what_was_edited_last() {
        let mut planner = planner(&[
            "2027-01-05 bank",
            "2026-01-02 invoice for Ana",
            "2027-01-04 rent",
            "2027-01-03 send invoice",
            "2027-01-06 proinvoice",
            "2027-01-07 9:00 call",
        ]);
        planner.set_details(1, "the invoice");
        planner.set_details(4, "invoice, invoice");
        planner.set_details(6, "ask for the invoice");
        for (id, edited_at) in [(1, 10), (2, 50), (3, 60), (4, 20), (5, 70), (6, 30)] {
            planner.change(id, |item| item.edited_at = edited_at);
        }
        let (mut ranker, now) = (Ranker::default(), at(10, 0).timestamp());
        let mut found = |query| -> Vec<i64> {
            let found = search(planner.items(), planner.texts(), query, now, &mut ranker).unwrap();
            found.iter().map(|l| l.item.id).collect()
        };
        assert_eq!(found("invoice"), [2, 4, 5, 6, 1]);
        // By when it is due, then what is past.
        assert_eq!(found(""), [4, 3, 1, 5, 6, 2]);
    }

    #[test]
    fn a_place_leads_to_its_item_while_there_is_one() {
        let mut planner = planner(&["14:00 invoice"]);
        planner.set_details(1, "Ask Ana first\nthen call Čeda");
        let now = at(10, 0).timestamp();
        let mut ranker = Ranker::default();
        let place =
            search(planner.items(), planner.texts(), "ceda", now, &mut ranker).unwrap()[0].place();
        let about = |planner: &Planner| {
            let listed = planner.listed(place);
            listed.map(|l| l.about(planner.texts(), "ceda", now, 1))
        };
        assert_eq!(about(&planner).unwrap(), "then call Čeda");
        planner.set_details(1, "Ask");
        assert_eq!(about(&planner).unwrap(), "Ask");
        planner.delete(1);
        assert_eq!(about(&planner), None);
    }

    #[test]
    fn what_a_query_finds_in_details_is_shown() {
        let mut planner = planner(&["14:00 invoice"]);
        planner.set_details(
            1,
            "Ask Ana first\n- [ ] then **call** Čeda\n\nand after all of the other things pay the bank",
        );
        let lines = |query, lines| {
            let mut ranker = Ranker::default();
            let now = at(10, 0).timestamp();
            let listed = agenda(planner.items(), planner.texts(), query, now, &mut ranker).unwrap();
            listed[0].about(planner.texts(), query, now, lines)
        };
        let about = |query| lines(query, 1);
        assert_eq!(lines("ana", 2), "Ask Ana first\n☐ then call Čeda");
        assert_eq!(lines("bank ana", 2), "…other things pay the bank");
        assert_eq!(about(""), "Ask Ana first");
        assert_eq!(about("invoice"), "Ask Ana first");
        assert_eq!(about("ana"), "Ask Ana first");
        assert_eq!(about("ceda"), "☐ then call Čeda");
        assert_eq!(about("bank ana"), "…other things pay the bank");
        assert_eq!(
            about("and"),
            "and after all of the other things pay the bank"
        );
    }
}
