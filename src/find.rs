//! Finds a text in an open one, for its highlights.

use crate::rank::{is_accent, plain_letters, starts_with};
use std::ops::Range;

/// Where `query` is in `text`, in characters and in order, whatever the case
/// and the accents of either. Not for a blank one.
pub fn occurrences(text: &str, query: &str) -> Vec<Range<usize>> {
    let query = plain_letters(query);
    let (mut found, mut end) = (Vec::new(), 0);
    if query.iter().all(|c| c.is_whitespace()) {
        return found;
    }
    for (at, (byte, c)) in text.char_indices().enumerate() {
        if at >= end
            && !is_accent(c)
            && let Some(len) = starts_with(&text[byte..], &query)
        {
            end = at + len;
            found.push(at..end);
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
        // An accent that is a character of its own belongs to its letter.
        assert_eq!(occurrences("Cafe\u{301} cafés", "cafe"), [0..5, 6..10]);
        assert_eq!(occurrences("éa phạm", "e\u{301}"), vec![0..1; 1]);
        assert_eq!(occurrences("Phạm, pham", "pham"), [0..4, 6..10]);
        assert!(occurrences("", "a").is_empty());
    }
}
