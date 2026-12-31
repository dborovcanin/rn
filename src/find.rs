//! Finds a text in an open one, for its highlights.

use nucleo_matcher::chars::{normalize, to_lower_case};
use std::ops::Range;

/// Where `query` is in `text`, in characters and in order, whatever the case
/// and the accents of either. Not for a blank one.
pub fn occurrences(text: &str, query: &str) -> Vec<Range<usize>> {
    let plain = |c: char| normalize(to_lower_case(c));
    let query: Vec<char> = query.chars().map(plain).collect();
    let mut found: Vec<Range<usize>> = Vec::new();
    if query.iter().all(|c| c.is_whitespace()) {
        return found;
    }
    for (at, (byte, _)) in text.char_indices().enumerate() {
        let mut rest = text[byte..].chars();
        if found.last().is_none_or(|last| last.end <= at)
            && query.iter().all(|c| rest.next().map(plain) == Some(*c))
        {
            found.push(at..at + query.len());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_found_whatever_its_case_and_accents() {
        let text = "Žurka: žur, ŽUR\nđak i MacBook zur";
        for (query, starts) in [
            ("zur", &[0, 7, 12, 30][..]),
            ("ŽUR", &[0, 7, 12, 30]),
            ("dak", &[16]),
            // Inside of a word, and with what is between two.
            ("book", &[25]),
            ("r, z", &[9]),
            ("žurkaa", &[]),
            ("book zur!", &[]),
            ("", &[]),
            (" ", &[]),
        ] {
            let len = query.chars().count();
            let found: Vec<_> = starts.iter().map(|at| *at..at + len).collect();
            assert_eq!(occurrences(text, query), found, "{query:?}");
        }
        assert_eq!(occurrences("aaaaa", "aa"), [0..2, 2..4]);
        assert!(occurrences("", "a").is_empty());
    }
}
