//! Ranking: which items a query finds, best first.
//!
//! The order is the fuzzy match score times `1 + boost`, where the boost
//! (0 to 1) comes from use and time: how often and how lately an item was
//! picked here, and for files when they were changed and made. A boost can
//! at most double a score, so a clearly better match still comes first,
//! while among similar matches the one you use, or just edited, wins.

use nucleo_matcher::chars::{normalize, to_lower_case};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::ops::Range;
use unicode_normalization::char::decompose_canonical;
use unicode_segmentation::UnicodeSegmentation;

/// Something a view lists and a query can find.
pub trait Item {
    /// The title. A match here counts twice a match elsewhere.
    fn name(&self) -> &str;
    /// Everything else to match: subtitle, keywords.
    fn haystack(&self) -> &str;
}

/// `text` for the matcher. It takes the accents off "š" but not off "Š", and
/// so of a few capital letters more: those are in lower case here.
pub(crate) fn matchable<'a>(text: &'a str, buf: &'a mut Vec<char>) -> Utf32Str<'a> {
    if text.is_ascii() || matches!(Utf32Str::new(text, buf), Utf32Str::Ascii(_)) {
        return Utf32Str::Ascii(text.as_bytes());
    }
    for c in buf.iter_mut().filter(|c| !c.is_ascii()) {
        let lower = to_lower_case(*c);
        if normalize(*c) == *c && normalize(lower) != lower {
            *c = lower;
        }
    }
    Utf32Str::Unicode(buf)
}

/// Fuzzy scoring with `nucleo-matcher`, keeping its buffers between queries.
pub struct Ranker {
    matcher: Matcher,
    buf: Vec<char>,
    indices: Vec<u32>,
}

impl Default for Ranker {
    fn default() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
            indices: Vec::new(),
        }
    }
}

impl Ranker {
    /// UTF-8 byte ranges of the characters matched in the displayed text.
    pub fn match_ranges(&mut self, text: &str, query: &str) -> Vec<Range<usize>> {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let haystack = matchable(text, &mut self.buf);
        let mut indices = Vec::new();
        if pattern
            .indices(haystack, &mut self.matcher, &mut indices)
            .is_none()
            || indices.is_empty()
        {
            return Vec::new();
        }
        indices.sort_unstable();
        let mut matches = indices.into_iter().peekable();
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (i, (start, grapheme)) in text.grapheme_indices(true).enumerate() {
            let end = start + grapheme.len();
            // Nucleo indexes Unicode by grapheme and its ASCII variant by
            // byte, including CRLF and strings with ASCII grapheme leaders.
            let next = match haystack {
                Utf32Str::Ascii(_) => end,
                Utf32Str::Unicode(_) => i + 1,
            };
            if matches.next_if(|&j| (j as usize) < next).is_none() {
                continue;
            }
            if let Some(last) = ranges.last_mut().filter(|last| last.end == start) {
                last.end = end;
            } else {
                ranges.push(start..end);
            }
            while matches.next_if(|&j| (j as usize) < next).is_some() {}
            if matches.peek().is_none() {
                break;
            }
        }
        ranges
    }

    /// Indices into `items` of what `query` finds, best first, at most
    /// `limit`; ties keep the items' order. A blank query finds every item,
    /// in order.
    pub fn rank<T: Item>(&mut self, items: &[T], query: &str, limit: usize) -> Vec<usize> {
        self.rank_by(items, query, limit, |_| 0.0)
    }

    /// `rank`, each score multiplied by `1 + boost(index)`. A blank query
    /// lists the boosted items first, most boosted first, then the rest in
    /// order, all of them.
    pub fn rank_by<T: Item>(
        &mut self,
        items: &[T],
        query: &str,
        limit: usize,
        boost: impl Fn(usize) -> f64,
    ) -> Vec<usize> {
        if query.trim().is_empty() {
            let mut order: Vec<(f64, usize)> = (0..items.len()).map(|i| (boost(i), i)).collect();
            order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            return order.into_iter().map(|(_, i)| i).collect();
        }
        let mut found: Vec<(f64, usize)> = self
            .scores(items, query)
            .into_iter()
            .map(|(score, i)| (score as f64 * (1.0 + boost(i)), i))
            .collect();
        let order = |a: &(f64, usize), b: &(f64, usize)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
        if limit < found.len() {
            found.select_nth_unstable_by(limit, order);
            found.truncate(limit);
        }
        found.sort_unstable_by(order);
        found.into_iter().map(|(_, i)| i).collect()
    }

    /// Root's order for `found` (indices into `items`, best first), keeping
    /// it within each group: names with the query at the start of their
    /// words, other names, then descriptions and keywords, where it must
    /// start words too: "slat" in "translations" is noise. With the number
    /// of names.
    pub fn names_first<T: Item>(
        &mut self,
        items: &[T],
        query: &str,
        found: Vec<usize>,
    ) -> (Vec<usize>, usize) {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let (mut order, mut inside, mut rest) = (Vec::new(), Vec::new(), Vec::new());
        for i in found {
            match self.name_fit(&pattern, items[i].name()) {
                Some((Fit::Words, _)) => order.push(i),
                Some(_) => inside.push(i),
                None => {
                    let rest_fit = self.fit_in(&pattern, items[i].haystack());
                    if rest_fit.is_some_and(|(fit, _)| fit == Fit::Words) {
                        rest.push(i);
                    }
                }
            }
        }
        order.append(&mut inside);
        let names = order.len();
        order.append(&mut rest);
        (order, names)
    }

    /// Indices into `items` of what `query` finds, in their order: in names
    /// as `names_first` does, with how well, more is better; else `in_text`,
    /// with `None`. That is for long texts, in which letters picked from here
    /// and there would find anything, and slowly.
    pub fn find<T: Item>(
        &mut self,
        items: &[T],
        query: &str,
        in_text: impl Fn(&T) -> bool,
    ) -> Vec<(usize, Option<(Fit, u32)>)> {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut found = |item: &T| match self.name_fit(&pattern, item.name()) {
            None => in_text(item).then_some(None),
            found => Some(found),
        };
        let found = |(i, item)| Some((i, found(item)?));
        items.iter().enumerate().filter_map(found).collect()
    }

    fn fit_in(&mut self, pattern: &Pattern, text: &str) -> Option<(Fit, u32)> {
        let text = matchable(text, &mut self.buf);
        fit(pattern, text, &mut self.matcher, &mut self.indices).map(|(score, fit)| (fit, score))
    }

    /// `None` too for letters picked across the words of a name.
    fn name_fit(&mut self, pattern: &Pattern, name: &str) -> Option<(Fit, u32)> {
        self.fit_in(pattern, name)
            .filter(|(fit, _)| *fit != Fit::Scattered || !name.contains(char::is_whitespace))
    }

    /// The match score of every item `query` finds, with its index.
    pub fn scores<T: Item>(&mut self, items: &[T], query: &str) -> Vec<(u32, usize)> {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                // Letters picked across the words of a name ("atom" in
                // "Manipulation Program") are as much noise as in other text.
                let text = matchable(item.name(), &mut self.buf);
                let name = if item.name().contains(char::is_whitespace) {
                    tight_score(&pattern, text, &mut self.matcher, &mut self.indices)
                } else {
                    pattern.score(text, &mut self.matcher)
                }
                .map(|s| s.saturating_mul(2));
                let rest = tight_score(
                    &pattern,
                    matchable(item.haystack(), &mut self.buf),
                    &mut self.matcher,
                    &mut self.indices,
                );
                name.max(rest).map(|score| (score, i))
            })
            .collect()
    }
}

/// The words of `query`, as the planner's index splits them.
pub(crate) fn words(query: &str) -> impl Iterator<Item = &str> {
    let words = query.split(|c: char| !in_word(c));
    words.filter(|word| !word.chars().all(is_accent))
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || is_accent(c)
}

/// Whether `c` is an accent of the letter before it, written on its own.
pub(crate) fn is_accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}')
}

/// A letter in lower case and without its accent, as the planner's index has it:
/// other than Latin ones keep theirs, and of what is no accent, as in an ø, only
/// that of a đ is left out. The matcher's own `normalize` takes an ạ for an o.
pub(crate) fn plain(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut letter = None;
    decompose_canonical(c, |part| {
        letter.get_or_insert(part);
    });
    match letter {
        Some(letter) if letter.is_ascii_alphabetic() => letter.to_ascii_lowercase(),
        _ if matches!(c, 'đ' | 'Đ') => 'd',
        _ => to_lower_case(c),
    }
}

/// The letters of `text`, each `plain`, without accents of their own.
pub(crate) fn plain_letters(text: &str) -> Vec<char> {
    text.chars().filter(|c| !is_accent(*c)).map(plain).collect()
}

/// How many characters at the start of `text` are `letters`, which are `plain`,
/// if it starts with them.
pub(crate) fn starts_with(text: &str, letters: &[char]) -> Option<usize> {
    let mut chars = text.chars().enumerate().filter(|(_, c)| !is_accent(*c));
    let mut same = |wanted: &char| chars.next().is_some_and(|(_, c)| plain(c) == *wanted);
    let starts = letters.iter().all(&mut same);
    starts.then(|| {
        chars
            .next()
            .map_or_else(|| text.chars().count(), |(at, _)| at)
    })
}

/// Where the first word of `query` starts one of `text`, if all of them do. As
/// the planner's index tells it, which does not know of accents nor that "Book"
/// starts a word in "MacBook".
pub(crate) fn words_start(text: &str, query: &str) -> Option<usize> {
    let mut starts = words(query).map(|word| word_start(text, &plain_letters(word)));
    let first = starts.next()??;
    starts.all(|start| start.is_some()).then_some(first)
}

/// Where a word of `text` starts with `word`, which is `plain`.
fn word_start(text: &str, word: &[char]) -> Option<usize> {
    let first = word.first()?;
    let starts = |at: &usize| {
        let at = *at;
        // Whether a word starts there is told faster than which letter it is.
        let last = text[..at].chars().next_back();
        last.is_none_or(|last| !in_word(last)) && starts_with(&text[at..], word).is_some()
    };
    // Only bytes that a letter like the first can start with are looked at;
    // no text has the byte 255.
    let first = if first.is_ascii() {
        *first as u8
    } else {
        u8::MAX
    };
    if text.is_ascii() {
        let upper = first.to_ascii_uppercase();
        return memchr::memchr2_iter(first, upper, text.as_bytes()).find(starts);
    }
    let bytes = text.bytes().enumerate();
    let likely = bytes.filter(|(_, b)| b.to_ascii_lowercase() == first || *b >= 0xC0);
    likely.map(|(at, _)| at).find(starts)
}

/// A word of the query this long may match inside a word of the text.
const TIGHT_RUN: usize = 3;

/// Where the characters a query matched lie in a text, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// Some were picked one by one out of the middle of words.
    Scattered,
    /// In one piece, `TIGHT_RUN` or longer, inside a word.
    Inside,
    /// Every run of them starts a word: "fm" for "file manager".
    Words,
}

/// `pattern`'s score in `text` and its fit, the worst of the query's words.
fn fit(
    pattern: &Pattern,
    text: Utf32Str,
    matcher: &mut Matcher,
    indices: &mut Vec<u32>,
) -> Option<(u32, Fit)> {
    let (mut score, mut worst) = (0, Fit::Words);
    for atom in &pattern.atoms {
        indices.clear();
        let mut found = atom.indices(text, matcher, indices)?;
        indices.sort_unstable();
        indices.dedup();
        let mut fit = word_fit(text, indices);
        // The matcher likes the start of a word better than one piece: the
        // S and "heet" of "Spreadsheet" for "sheet".
        if fit == Fit::Scattered {
            indices.clear();
            if let Some(whole) = matcher.substring_indices(text, atom.needle_text(), indices) {
                (found, fit) = (whole, word_fit(text, indices));
            }
        }
        score += u32::from(found);
        worst = worst.min(fit);
    }
    Some((score, worst))
}

/// The fit of one word of the query, matched at `indices`, in order.
fn word_fit(text: Utf32Str, indices: &[u32]) -> Fit {
    let starts_word = |i: u32| {
        let c = text.get(i);
        i == 0 || {
            let before = text.get(i - 1);
            !before.is_alphanumeric() || before.is_lowercase() && c.is_uppercase()
        }
    };
    let mut k = 0;
    while k < indices.len() {
        let start = indices[k];
        let run = indices[k..]
            .iter()
            .zip(start..)
            .take_while(|(i, expected)| **i == *expected)
            .count();
        if !starts_word(start) {
            return if run == indices.len() && run >= TIGHT_RUN {
                Fit::Inside
            } else {
                Fit::Scattered
            };
        }
        k += run;
    }
    Fit::Words
}

/// `pattern`'s score in `text` when the match is tight: each word of the
/// query starts words or is there in one piece. Letters picked out of long
/// text are noise: "magistrala" across "file manager written in Rust…", or
/// "slat" as the s of "standard" and the lat of "emulator".
pub(crate) fn tight_score(
    pattern: &Pattern,
    text: Utf32Str,
    matcher: &mut Matcher,
    indices: &mut Vec<u32>,
) -> Option<u32> {
    fit(pattern, text, matcher, indices)
        .filter(|(_, fit)| *fit != Fit::Scattered)
        .map(|(score, _)| score)
}

/// What an item's boost is made of. Times are Unix seconds.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signals {
    /// Times picked here.
    pub uses: u32,
    pub last_used: i64,
    /// For files: last modified, and created.
    pub modified: Option<i64>,
    pub created: Option<i64>,
}

/// How much each signal weighs, summing to 1 at most.
#[derive(Debug, Clone, Copy)]
pub struct Weights {
    pub use_: f64,
    pub modified: f64,
    pub created: f64,
}

impl Weights {
    /// Apps: only use counts.
    pub const APPS: Weights = Weights {
        use_: 1.0,
        modified: 0.0,
        created: 0.0,
    };
    /// Files: use first, then a recent edit, then a recent creation.
    pub const FILES: Weights = Weights {
        use_: 0.6,
        modified: 0.3,
        created: 0.1,
    };
}

const DAY: f64 = 86_400.0;
/// Uses count fully at this many; beyond it more uses add nothing.
const USES_FULL: f64 = 20.0;

/// `0.5` per `half_life` of `age`: 1 now, 0.5 a half-life ago, toward 0.
pub fn decay(age_secs: i64, half_life_days: f64) -> f64 {
    let age = age_secs.max(0) as f64 / DAY;
    0.5f64.powf(age / half_life_days)
}

/// The use part of a boost, 0 to 1: more uses count, with diminishing
/// returns, and fade with a week's half-life since the last one.
pub fn frecency(uses: u32, last_used: i64, now: i64) -> f64 {
    if uses == 0 {
        return 0.0;
    }
    let count = ((1.0 + uses as f64).ln() / (1.0 + USES_FULL).ln()).min(1.0);
    count * decay(now - last_used, 7.0)
}

/// The boost, 0 to 1, of an item with `signals` at `now`.
pub fn boost(signals: &Signals, weights: Weights, now: i64) -> f64 {
    let used = frecency(signals.uses, signals.last_used, now);
    let modified = signals.modified.map_or(0.0, |t| decay(now - t, 14.0));
    let created = signals.created.map_or(0.0, |t| decay(now - t, 30.0));
    (weights.use_ * used + weights.modified * modified + weights.created * created).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct It(&'static str, &'static str);
    impl Item for It {
        fn name(&self) -> &str {
            self.0
        }
        fn haystack(&self) -> &str {
            self.1
        }
    }

    const ITEMS: &[It] = &[
        It("Files", "Access and organize files"),
        It("Firefox", "Web Browser"),
        It("Foot", "Terminal"),
        It("Settings", "Firewall and more"),
    ];

    #[test]
    fn capital_letters_with_accents_are_found_without_them() {
        let mut ranker = Ranker::default();
        let names = ["Šta", "ĐAK", "Čačak", "Ćao", "Moja Žurka", "Élan", "Łódź"];
        let items = names.map(|name| It(name, ""));
        for (query, found) in [
            ("sta", "Šta"),
            ("šta", "Šta"),
            ("ŠTA", "Šta"),
            ("dak", "ĐAK"),
            ("đak", "ĐAK"),
            ("cacak", "Čačak"),
            ("čačak", "Čačak"),
            ("cao", "Ćao"),
            ("zurka", "Moja Žurka"),
            ("moja žur", "Moja Žurka"),
            ("elan", "Élan"),
            ("lodz", "Łódź"),
        ] {
            let ranked = ranker.rank(&items, query, usize::MAX);
            let ranked: Vec<&str> = ranked.into_iter().map(|i| names[i]).collect();
            assert_eq!(ranked, [found], "{query}");
            assert_eq!(ranker.find(&items, query, |_| false).len(), 1, "{query}");
        }
        // Another accent is another letter.
        assert!(ranker.rank(&items, "ćačak", usize::MAX).is_empty());
        assert_eq!(
            ranker.match_ranges("Moja Žurka", "zur"),
            std::slice::from_ref(&(5..9))
        );
    }

    #[test]
    fn what_is_found_in_order_starts_words_of_the_rest() {
        let mut ranker = Ranker::default();
        for query in ["fi", "fire", "fo", "sett", "wall", "ngs"] {
            let ranked = ranker.rank(ITEMS, query, usize::MAX);
            let (mut expected, _) = ranker.names_first(ITEMS, query, ranked);
            expected.sort_unstable();
            let in_text = |item: &It| words_start(item.1, query).is_some();
            let found = ranker.find(ITEMS, query, in_text);
            let found: Vec<usize> = found.into_iter().map(|(i, _)| i).collect();
            assert_eq!(found, expected, "{query}");
        }
        let text = "Žurka: pozovi Anu i Čedu.\nKafić-bar, MacBook (hitno)";
        for (query, found) in [
            ("žurka", "Žurka"),
            ("zurka", "Žurka"),
            ("ŽURKA an", "Žurka"),
            ("cedu kaf", "Čedu"),
            ("čedu", "Čedu"),
            ("ćedu", "Čedu"),
            ("bar", "bar"),
            ("bar/kafić", "bar"),
            ("mac", "MacBook"),
            ("book", ""),
            ("(hit", "hitno"),
            ("ozovi", ""),
            ("zurka sutra", ""),
            // Only the first letters of words.
            ("zpa", ""),
            // One byte, as Unicode counts, but two in the text.
            ("«", ""),
            ("ž«", "Žurka"),
        ] {
            let at = text.find(found).filter(|_| !found.is_empty());
            assert_eq!(words_start(text, query), at, "{query}");
        }
        let items = [It("Žurka", text), It("x", text)];
        let found = ranker.find(&items, "zurka", |_| true);
        let by_name: Vec<bool> = found.iter().map(|(_, name)| name.is_some()).collect();
        assert_eq!(by_name, [true, false]);
    }

    #[test]
    fn highlight_ranges_follow_fuzzy_matches_and_utf8_boundaries() {
        let mut ranker = Ranker::default();
        assert_eq!(
            ranker.match_ranges("Filip@example.org", "fili"),
            std::slice::from_ref(&(0..4))
        );
        assert_eq!(ranker.match_ranges("a\r\nbxc", "abc"), [0..1, 3..4, 5..6]);
        assert_eq!(
            ranker.match_ranges("👩‍💻 Cafe\u{301}", "cafe"),
            std::slice::from_ref(&(12..18))
        );
        assert_eq!(
            ranker.match_ranges("e\u{301}x", "x"),
            std::slice::from_ref(&(3..4))
        );
        assert!(ranker.match_ranges("first line", "line nowhere").is_empty());
        assert!(ranker.match_ranges("first line", " ").is_empty());
    }

    #[test]
    fn blank_query_lists_everything_in_order() {
        assert_eq!(Ranker::default().rank(ITEMS, "  ", 2), [0, 1, 2, 3]);
    }

    #[test]
    fn name_matches_rank_above_haystack_matches() {
        let found = Ranker::default().rank(ITEMS, "fire", 10);
        assert_eq!(found.first(), Some(&1));
        assert!(found.contains(&3));
        assert!(!found.contains(&2));
    }

    #[test]
    fn haystack_matches_must_be_tight() {
        const APPS: &[It] = &[
            It(
                "Yazi File Manager",
                "Blazing fast terminal file manager written in Rust, based on async I/O",
            ),
            It("LibreOffice Calc", "Spreadsheet LibreOffice"),
        ];
        let mut ranker = Ranker::default();
        // Letters picked one by one across the description.
        assert!(ranker.rank(APPS, "magistrala", 10).is_empty());
        // Word starts, a run inside a word, and a camel-case start.
        assert_eq!(ranker.rank(APPS, "fama", 10), [0]);
        assert_eq!(ranker.rank(APPS, "anag", 10), [0]);
        assert_eq!(ranker.rank(APPS, "sheet", 10), [1]);
        assert_eq!(ranker.rank(APPS, "o", 10), [1, 0]);
    }

    #[test]
    fn names_of_several_words_must_match_tightly() {
        const APPS: &[It] = &[
            It("GNU Image Manipulation Program", "Image Editor"),
            It("Firefox", "Web Browser"),
        ];
        let mut ranker = Ranker::default();
        // "atom" picked across "Manipulation Program".
        assert!(ranker.rank(APPS, "atom", 10).is_empty());
        assert_eq!(ranker.rank(APPS, "gimp", 10), [0]);
        assert_eq!(ranker.rank(APPS, "image", 10), [0]);
        // A one-word name still matches loosely.
        assert_eq!(ranker.rank(APPS, "ffx", 10), [1]);
    }

    #[test]
    fn use_lifts_similar_matches_but_not_poor_ones() {
        let mut ranker = Ranker::default();
        // Firefox and Files both match "fi" in the name; Files is boosted.
        let found = ranker.rank_by(ITEMS, "fi", 10, |i| if i == 0 { 1.0 } else { 0.0 });
        assert_eq!(found[0], 0);
        // A blank query lists the boosted first, then the rest in order.
        let found = ranker.rank_by(ITEMS, "", 10, |i| if i == 2 { 0.5 } else { 0.0 });
        assert_eq!(found, [2, 0, 1, 3]);
    }

    #[test]
    fn boosts_fade_and_stay_within_bounds() {
        let now = 1_000_000_000;
        assert_eq!(frecency(0, now, now), 0.0);
        assert!(frecency(3, now, now) < frecency(10, now, now));
        assert!(frecency(10, now - 14 * 86_400, now) < frecency(10, now, now) / 3.0);
        assert!((decay(7 * 86_400, 7.0) - 0.5).abs() < 1e-9);
        let all = Signals {
            uses: 1000,
            last_used: now,
            modified: Some(now),
            created: Some(now),
        };
        assert!((boost(&all, Weights::FILES, now) - 1.0).abs() < 1e-9);
        let edited = Signals {
            modified: Some(now - 86_400),
            ..Signals::default()
        };
        let old = Signals {
            modified: Some(now - 365 * 86_400),
            ..Signals::default()
        };
        assert!(boost(&edited, Weights::FILES, now) > boost(&old, Weights::FILES, now));
        assert_eq!(boost(&edited, Weights::APPS, now), 0.0);
    }

    #[test]
    fn a_run_inside_a_word_does_not_excuse_letters_from_other_words() {
        const APPS: &[It] = &[
            It(
                "XTerm",
                "standard terminal emulator for the X window system",
            ),
            It("Document Scanner", "Make a digital copy scan flatbed adf"),
            It("Slate", "Minimal note-taking scratchpad"),
        ];
        let mut ranker = Ranker::default();
        assert_eq!(ranker.rank(APPS, "slat", 10), [2]);
        // Each word of the query on its own, in any order.
        assert_eq!(ranker.rank(APPS, "emul term", 10), [0]);
        assert_eq!(ranker.rank(APPS, "docscan", 10), [1]);
    }

    #[test]
    fn root_puts_words_of_names_first_and_descriptions_last() {
        const APPS: &[It] = &[
            It("Qt Linguist", "Add translations to Qt applications"),
            It("Translate", "To English"),
            It("Notes", "A slate to write on"),
            It("Slate", "Minimal note-taking scratchpad"),
        ];
        let mut ranker = Ranker::default();
        // However much more the others are used.
        let found = ranker.rank_by(APPS, "slat", 10, |i| if i == 3 { 0.0 } else { 1.0 });
        assert_eq!(found.len(), 4);
        assert_eq!(ranker.names_first(APPS, "slat", found), (vec![3, 1, 2], 2));
        let found = ranker.rank(ITEMS, "fire", 10);
        assert_eq!(ranker.names_first(ITEMS, "fire", found), (vec![1, 3], 1));
        // A one-word name still matches loosely.
        assert_eq!(ranker.names_first(ITEMS, "ffx", vec![1]), (vec![1], 1));
    }

    #[test]
    fn limit_caps_the_results() {
        assert_eq!(Ranker::default().rank(ITEMS, "f", 1).len(), 1);
    }

    #[test]
    fn a_limited_ranking_is_the_same_prefix_even_with_ties() {
        let entries: Vec<_> = (0..100).map(|_| It("item", "")).collect();
        let mut ranker = Ranker::default();
        let boost = |i: usize| (i % 3) as f64;
        let all = ranker.rank_by(&entries, "item", usize::MAX, boost);
        assert_eq!(ranker.rank_by(&entries, "item", 9, boost), all[..9]);
    }
}
