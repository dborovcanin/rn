//! Ranking any items for any query with any boosts: never panics, finds
//! each item at most once, keeps to the limit, and a blank query lists all.
//! Files ranked by use and times: name matches always first.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rn::files::{self, Candidate, Hit};
use rn::rank::{self, Item, Ranker, Signals, Weights};

struct It(String, String);
impl Item for It {
    fn name(&self) -> &str {
        &self.0
    }
    fn haystack(&self) -> &str {
        &self.1
    }
}

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let mut parts = text.split('\u{1}');
    let query = parts.next().unwrap_or_default().to_string();
    let items: Vec<It> = parts
        .map(|p| {
            let (name, rest) = p.split_once('\u{2}').unwrap_or((p, ""));
            It(name.into(), rest.into())
        })
        .collect();
    let limit = data.first().map_or(5, |b| (*b as usize) % 20);
    // Boosts from the bytes, including the odd ones: NaN, negative, huge.
    let boost = |i: usize| match data.get(i).copied().unwrap_or(0) % 5 {
        0 => 0.0,
        1 => 1.0,
        2 => f64::NAN,
        3 => -3.0,
        _ => 1e300,
    };
    let found = Ranker::default().rank_by(&items, &query, limit, boost);
    let mut seen = found.clone();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), found.len(), "an item found twice");
    assert!(found.iter().all(|&i| i < items.len()));
    if query.trim().is_empty() {
        assert_eq!(found.len(), items.len());
    } else {
        assert!(found.len() <= limit);
    }

    // Times far in the past and future, and use counts at the extremes.
    let at = |i: usize| i64::from(data.get(i).copied().unwrap_or(0)) * 1_000_000_007 - (1 << 40);
    let signals = Signals { uses: u32::MAX, last_used: at(1), modified: Some(at(2)), created: Some(i64::MIN) };
    let b = rank::boost(&signals, Weights::FILES, at(3));
    assert!((0.0..=1.0).contains(&b), "boost {b} out of bounds");

    let candidates: Vec<Candidate> = items
        .iter()
        .enumerate()
        .map(|(i, it)| Candidate {
            hit: Hit { path: it.0.clone(), is_dir: false, name_match: i % 2 == 0, closeness: 0, score: i as u32 },
            modified: Some(at(i)),
            created: None,
            executable: None,
        })
        .collect();
    let ranked = files::rank(candidates, |_| signals, at(4), limit);
    assert!(ranked.len() <= limit);
    let first_path = ranked.iter().position(|c| !c.hit.name_match).unwrap_or(ranked.len());
    assert!(ranked[first_path..].iter().all(|c| !c.hit.name_match), "a name match below a path match");
});
