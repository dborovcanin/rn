//! Views: what the window lists. The root search is one; every other view has
//! a name for `rn toggle <name>` and may have a prefix typed in the window.

pub const ROOT: &str = "root";
/// Root considers files starting at this many characters of input.
pub const ROOT_FILES_FROM: usize = 2;
/// `rn query root` lists this many apps matched by name before files, so that
/// they do not take up its whole limit. The window lists every app first.
pub const ROOT_APPS_FIRST: usize = 6;
/// Maximum number of apps, menus and scripts considered for the root view.
pub const ROOT_APP_CANDIDATES: usize = 50;

/// What a view lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Apps, then files.
    Root,
    Apps,
    Files,
    Clipboard,
    /// The calculator and conversions alone.
    Calc,
    Scripts,
    /// The forecast: home, or the place typed.
    Weather,
    /// The text typed, in other languages.
    Translate,
    Calendar,
    /// The emoji picker.
    Emoji,
    /// The AI chat, in place of the search field and the list.
    Ai,
    /// A script's own view; not in `VIEWS`, opened by running the script.
    Script,
    /// A web search engine's view; not in `VIEWS`, opened by its prefix.
    Web,
    /// A quick action menu; not in `VIEWS`, opened by `rn quick`.
    Quick,
}

pub struct View {
    pub name: &'static str,
    /// Shown in the chip left of the search field.
    pub title: &'static str,
    /// Typed as `<prefix>:` at the start of a root query; `=` without the
    /// colon.
    pub prefix: Option<&'static str>,
    /// Lists everything before anything is typed; otherwise the window stays
    /// compact (the search field alone) until the first character. The
    /// default, which `[views.<name>] compact` changes.
    pub lists_when_empty: bool,
    pub kind: Kind,
    /// What it finds, for `rn help`.
    pub about: &'static str,
}

pub const VIEWS: &[View] = &[
    View {
        name: ROOT,
        title: "Search",
        prefix: None,
        lists_when_empty: false,
        kind: Kind::Root,
        about: "apps, files, calculations, scripts and menus",
    },
    View {
        name: "apps",
        title: "Applications",
        prefix: Some("a"),
        lists_when_empty: true,
        kind: Kind::Apps,
        about: "applications, most used first",
    },
    View {
        name: "files",
        title: "Files",
        prefix: Some("f"),
        lists_when_empty: true,
        kind: Kind::Files,
        about: "files and folders by name, with a preview",
    },
    View {
        name: "clipboard",
        title: "Clipboard",
        prefix: Some("c"),
        lists_when_empty: true,
        kind: Kind::Clipboard,
        about: "what you copied, with a preview",
    },
    View {
        name: "calc",
        title: "Calculator",
        prefix: Some("="),
        lists_when_empty: false,
        kind: Kind::Calc,
        about: "calculations, units, currencies, bases, colours",
    },
    View {
        name: "scripts",
        title: "Scripts",
        prefix: Some("s"),
        lists_when_empty: true,
        kind: Kind::Scripts,
        about: "your own scripts",
    },
    View {
        name: "weather",
        title: "Weather",
        prefix: Some("w"),
        lists_when_empty: true,
        kind: Kind::Weather,
        about: "the forecast at home, or for a place typed",
    },
    View {
        name: "translate",
        title: "Translate",
        prefix: Some("l"),
        lists_when_empty: false,
        kind: Kind::Translate,
        about: "a text in your languages, or `text to German`",
    },
    View {
        name: "calendar",
        title: "Calendar",
        prefix: Some("cal"),
        lists_when_empty: true,
        kind: Kind::Calendar,
        about: "a month, date arithmetic, time zones, Unix time",
    },
    View {
        name: "emoji",
        title: "Emoji",
        prefix: Some("e"),
        lists_when_empty: true,
        kind: Kind::Emoji,
        about: "emoji by name, to copy",
    },
    View {
        name: "ai",
        title: "Quick AI",
        prefix: Some("ai"),
        lists_when_empty: true,
        kind: Kind::Ai,
        about: "a chat with Codex or Claude Code",
    },
];

impl View {
    /// Whether it can open as the search field alone. The calendar's keys move
    /// in the month shown, and the chat has a field of its own.
    pub fn can_be_compact(&self) -> bool {
        !matches!(self.kind, Kind::Calendar | Kind::Ai)
    }

    /// The prefix as typed: `a:`, or `=`.
    pub fn typed_prefix(&self) -> Option<String> {
        let prefix = self.prefix?;
        Some(if prefix == "=" {
            prefix.into()
        } else {
            format!("{prefix}:")
        })
    }
}

pub fn index(name: &str) -> Option<usize> {
    VIEWS.iter().position(|v| v.name == name)
}

/// A known prefix at the start of `query`: the view and the rest of the
/// query, without the space after the colon. Anything else is plain text.
pub fn split_prefix(query: &str) -> Option<(usize, &str)> {
    if let Some(rest) = query.strip_prefix('=')
        && let Some(view) = VIEWS.iter().position(|v| v.prefix == Some("="))
    {
        return Some((view, rest.trim_start()));
    }
    let (prefix, rest) = query.split_once(':')?;
    let view = VIEWS.iter().position(|v| v.prefix == Some(prefix))?;
    Some((view, rest.strip_prefix(' ').unwrap_or(rest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_match_exactly_at_the_start() {
        let apps = index("apps").unwrap();
        assert_eq!(split_prefix("a:fire"), Some((apps, "fire")));
        assert_eq!(split_prefix("a: fire"), Some((apps, "fire")));
        assert_eq!(split_prefix("a:"), Some((apps, "")));
        assert_eq!(split_prefix("ab:fire"), None);
        assert_eq!(split_prefix("http://x"), None);
        assert_eq!(split_prefix("fire"), None);
        assert_eq!(
            split_prefix("f:report"),
            Some((index("files").unwrap(), "report"))
        );
        assert_eq!(split_prefix("c:"), Some((index("clipboard").unwrap(), "")));
        let calc = index("calc").unwrap();
        assert_eq!(split_prefix("=2+2"), Some((calc, "2+2")));
        assert_eq!(split_prefix("= 5 ft to cm"), Some((calc, "5 ft to cm")));
        assert_eq!(split_prefix("=:x"), Some((calc, ":x")));
    }
}
