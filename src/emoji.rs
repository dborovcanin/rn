//! The emoji picker's list: every emoji in Unicode's CLDR data, by name,
//! with its GitHub shortcodes and its group as keywords, so `joy`, `animal`
//! and `🐱` all find something. Skin-tone variants are listed only when the
//! query asks for one with `skin` or `tone`.

use crate::rank::{Item, Ranker};
use std::sync::OnceLock;

pub struct Emoji {
    pub emoji: &'static str,
    /// The CLDR name: `grinning face`, `thumbs up: dark skin tone`.
    pub name: &'static str,
    /// The group as shown: `Smileys & Emotion`.
    pub group: &'static str,
    /// The first GitHub shortcode, `:grinning:`, or nothing.
    pub shortcode: String,
    haystack: String,
}

impl Emoji {
    /// The frecency key of a pick.
    pub fn key(&self) -> String {
        format!("emoji:{}", self.emoji)
    }

    /// The name as a title: `Grinning face`.
    pub fn title(&self) -> String {
        let mut chars = self.name.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    }
}

impl Item for Emoji {
    fn name(&self) -> &str {
        self.name
    }

    fn haystack(&self) -> &str {
        &self.haystack
    }
}

struct List {
    all: Vec<Emoji>,
    /// `all[..base]` have no skin tone; the variants follow.
    base: usize,
}

fn list() -> &'static List {
    static LIST: OnceLock<List> = OnceLock::new();
    LIST.get_or_init(|| {
        let entry = |e: &'static emojis::Emoji| {
            let group = group_name(e.group());
            let shortcodes: Vec<&str> = e.shortcodes().collect();
            Emoji {
                emoji: e.as_str(),
                name: e.name(),
                group,
                shortcode: e.shortcode().map(|s| format!(":{s}:")).unwrap_or_default(),
                haystack: format!("{} {} {}", e.as_str(), shortcodes.join(" "), group),
            }
        };
        let mut all: Vec<Emoji> = emojis::iter().map(entry).collect();
        let base = all.len();
        let toned = emojis::iter()
            .filter_map(|e| e.skin_tones())
            .flat_map(|tones| tones.skip(1));
        all.extend(toned.map(entry));
        List { all, base }
    })
}

fn group_name(group: emojis::Group) -> &'static str {
    use emojis::Group::*;
    match group {
        SmileysAndEmotion => "Smileys & Emotion",
        PeopleAndBody => "People & Body",
        AnimalsAndNature => "Animals & Nature",
        FoodAndDrink => "Food & Drink",
        TravelAndPlaces => "Travel & Places",
        Activities => "Activities",
        Objects => "Objects",
        Symbols => "Symbols",
        Flags => "Flags",
    }
}

/// Whether `query` asks for skin-tone variants: a word `skin` or `tone`,
/// not `stone`.
fn wants_tones(query: &str) -> bool {
    query
        .split_whitespace()
        .any(|word| ["skin", "tone", "tones"].contains(&word.to_lowercase().as_str()))
}

/// What `query` finds, best first, at most `limit`, each score raised by
/// `boost` (by emoji). A blank query lists the boosted first, then the rest
/// in Unicode's order.
pub fn search(
    ranker: &mut Ranker,
    query: &str,
    limit: usize,
    boost: impl Fn(&Emoji) -> f64,
) -> Vec<&'static Emoji> {
    let list = list();
    // The matcher compares an emoji sequence by its first character, so
    // 🇺🇸 would find 🇺🇦 first, and it ranks 😺 above 🐱 for `cat`. The
    // emoji typed itself, skin tone and all, or the one named by `:code:`,
    // comes first. A bare code of 3 letters or more comes first too, below
    // the emoji already picked that the query finds: `a` or `up` would
    // otherwise always put 🅰️ or 🆙 on top.
    let typed = query.trim();
    let code = typed.trim_matches(':').to_lowercase();
    let wrapped = typed.len() > 2 && typed.starts_with(':') && typed.ends_with(':');
    let (exact, explicit) = match emojis::get(typed) {
        Some(e) => (Some(e), true),
        None if wrapped || code.chars().count() >= 3 => (emojis::get_by_shortcode(&code), wrapped),
        None => (None, false),
    };
    let exact = exact.and_then(|e| list.all.iter().find(|entry| entry.emoji == e.as_str()));
    // Shortcodes are shown as `:rocket:`; the colons are not in the haystack.
    let query = query.replace(':', " ");
    let items = if wants_tones(&query) {
        &list.all[..]
    } else {
        &list.all[..list.base]
    };
    let mut found: Vec<&'static Emoji> = ranker
        .rank_by(items, &query, limit, |i| boost(&items[i]))
        .into_iter()
        .map(|i| &items[i])
        .filter(|e| exact.is_none_or(|x| x.emoji != e.emoji))
        .collect();
    if let Some(exact) = exact {
        let at = if explicit {
            0
        } else {
            found.iter().take_while(|e| boost(e) > 0.0).count()
        };
        found.insert(at, exact);
    }
    found.truncate(limit);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(query: &str) -> Vec<&'static str> {
        search(&mut Ranker::default(), query, 10, |_| 0.0)
            .into_iter()
            .map(|e| e.emoji)
            .collect()
    }

    #[test]
    fn names_shortcodes_groups_and_the_emoji_itself_match() {
        assert_eq!(find("grinning face").first(), Some(&"😀"));
        assert!(find("joy").contains(&"😂"));
        assert!(find("animals cat").contains(&"🐱"));
        assert_eq!(find("🚀").first(), Some(&"🚀"));
        assert_eq!(find(":rocket:").first(), Some(&"🚀"));
    }

    #[test]
    fn an_exact_shortcode_comes_first() {
        for (query, emoji) in [
            (":heart:", "❤️"),
            ("cat", "🐱"),
            (":fire:", "🔥"),
            ("bee", "🐝"),
            ("Cat", "🐱"),
            (":UP:", "🆙"),
        ] {
            let found = find(query);
            assert_eq!(found.first(), Some(&emoji), "{query}");
            assert_eq!(found.iter().filter(|e| **e == emoji).count(), 1);
        }
    }

    #[test]
    fn a_short_or_bare_code_leaves_the_ranking_to_match_and_use() {
        assert_ne!(find("a").first(), Some(&"🅰️"));
        assert_ne!(find("up").first(), Some(&"🆙"));
        let used = |query| {
            search(&mut Ranker::default(), query, 3, |e| {
                if e.emoji == "😺" { 1.0 } else { 0.0 }
            })
            .into_iter()
            .map(|e| e.emoji)
            .collect::<Vec<_>>()
        };
        assert_eq!(used("cat")[..2], ["😺", "🐱"]);
        assert_eq!(used(":cat:")[0], "🐱");
    }

    #[test]
    fn an_exact_emoji_comes_first() {
        for emoji in ["🇺🇸", "🇷🇸", "👩‍💻", "👍🏿"] {
            let found = find(emoji);
            assert_eq!(found.first(), Some(&emoji));
            assert_eq!(found.iter().filter(|e| **e == emoji).count(), 1);
        }
    }

    #[test]
    fn skin_tones_only_when_asked() {
        assert!(!find("thumbs up").iter().any(|e| e.contains('\u{1F3FF}')));
        assert!(find("thumbs up dark skin").contains(&"👍🏿"));
        assert!(!find("stone").iter().any(|e| e.contains('\u{1F3FB}')));
    }

    #[test]
    fn a_blank_query_lists_everything_used_first() {
        let all = search(&mut Ranker::default(), "", usize::MAX, |_| 0.0);
        assert!(all.len() > 1900);
        assert_eq!(all[0].emoji, "😀");
        let used = search(&mut Ranker::default(), "", 3, |e| {
            if e.emoji == "🚀" { 1.0 } else { 0.0 }
        });
        assert_eq!(used[0].emoji, "🚀");
        assert_eq!(used.len(), 3);
    }
}
