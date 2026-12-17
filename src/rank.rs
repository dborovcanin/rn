//! Ranking: which items a query finds, best first.
//!
//! The order is the fuzzy match score times `1 + boost`, where the boost
//! (0 to 1) comes from use and time: how often and how lately an item was
//! picked here, and for files when they were changed and made. A boost can
//! at most double a score, so a clearly better match still comes first,
//! while among similar matches the one you use, or just edited, wins.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Something a view lists and a query can find.
pub trait Item {
    /// The title. A match here counts twice a match elsewhere.
    fn name(&self) -> &str;
    /// Everything else to match: subtitle, keywords.
    fn haystack(&self) -> &str;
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
        let haystack = Utf32Str::new(text, &mut self.buf);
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

    /// Which of `found` (indices into `items`) `query` matches in the name,
    /// not only elsewhere.
    pub fn name_matches<T: Item>(
        &mut self,
        items: &[T],
        query: &str,
        found: &[usize],
    ) -> Vec<bool> {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        found
            .iter()
            .map(|&i| {
                let name = Utf32Str::new(items[i].name(), &mut self.buf);
                pattern.score(name, &mut self.matcher).is_some()
            })
            .collect()
    }

    /// Put name matches first while retaining rank within each group.
    pub fn names_first<T: Item>(
        &mut self,
        items: &[T],
        query: &str,
        found: Vec<usize>,
    ) -> (Vec<usize>, usize) {
        let names = self.name_matches(items, query, &found);
        let (mut matching, rest): (Vec<_>, Vec<_>) =
            found.into_iter().zip(names).partition(|(_, name)| *name);
        let leading = matching.len();
        matching.extend(rest);
        (matching.into_iter().map(|(i, _)| i).collect(), leading)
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
                let text = Utf32Str::new(item.name(), &mut self.buf);
                let name = if item.name().contains(char::is_whitespace) {
                    tight_score(&pattern, text, &mut self.matcher, &mut self.indices)
                } else {
                    pattern.score(text, &mut self.matcher)
                }
                .map(|s| s.saturating_mul(2));
                let rest = tight_score(
                    &pattern,
                    Utf32Str::new(item.haystack(), &mut self.buf),
                    &mut self.matcher,
                    &mut self.indices,
                );
                name.max(rest).map(|score| (score, i))
            })
            .collect()
    }
}

/// Matched characters this many in a row count even inside a word.
const TIGHT_RUN: usize = 3;

/// `pattern`'s score in `text` when the match is tight: every run of
/// matched characters starts a word or is `TIGHT_RUN` long. Letters picked
/// one by one out of long text ("magistrala" across "file manager written
/// in Rust…") are noise, while "fm" for "file manager" is not.
pub(crate) fn tight_score(
    pattern: &Pattern,
    text: Utf32Str,
    matcher: &mut Matcher,
    indices: &mut Vec<u32>,
) -> Option<u32> {
    indices.clear();
    let score = pattern.indices(text, matcher, indices)?;
    indices.sort_unstable();
    indices.dedup();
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
        if run < TIGHT_RUN && !starts_word(start) {
            return None;
        }
        k += run;
    }
    Some(score)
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
    fn tells_name_matches_from_haystack_matches() {
        let mut ranker = Ranker::default();
        let found = ranker.rank(ITEMS, "fire", 10);
        let names = ranker.name_matches(ITEMS, "fire", &found);
        let by_name: Vec<usize> = found
            .iter()
            .zip(names)
            .filter(|(_, n)| *n)
            .map(|(i, _)| *i)
            .collect();
        assert_eq!(by_name, [1]);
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
