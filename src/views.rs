//! Views: what the window lists. The root search is one; every other view has
//! a name for `rn toggle <name>` and may have a prefix typed in the window.

pub const ROOT: &str = "root";
/// Root considers files starting at this many characters of input.
pub const ROOT_FILES_FROM: usize = 2;
/// `rn query root` lists this many apps matched by name before files, so that
/// they do not take up its whole limit. The window lists every app first.
pub const ROOT_APPS_FIRST: usize = 6;
/// Maximum number of apps, menus and scripts listed in the root view.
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
    /// The planner's items still to do.
    Reminders,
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
    /// colon. The default, which `[views.<name>] prefix` changes.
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
        name: "reminders",
        title: "Reminders",
        prefix: Some("rem"),
        lists_when_empty: true,
        kind: Kind::Reminders,
        about: "reminders and notes to come; `9am call Ana` adds one",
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
}

pub fn index(name: &str) -> Option<usize> {
    VIEWS.iter().position(|v| v.name == name)
}

/// Whether a prefix can be typed as `<prefix>:` and read back. `!` at the
/// start is a command's in root, whatever follows.
pub fn typeable(prefix: &str) -> bool {
    !prefix.is_empty()
        && !prefix.starts_with('!')
        && !prefix.contains(|c: char| c == ':' || c == '=' || c.is_whitespace())
}

/// A prefix as typed: `a:`, or `=`.
fn typed(prefix: &str) -> String {
    if prefix == "=" {
        prefix.into()
    } else {
        format!("{prefix}:")
    }
}

/// The prefix that opens each of `VIEWS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefixes([Option<String>; VIEWS.len()]);

impl Default for Prefixes {
    fn default() -> Self {
        Self::configured(|_| None).0
    }
}

impl Prefixes {
    /// Each view's prefix as `set` gives it by the view's name, "" for none,
    /// else its default; and what is wrong with them. One that is set goes
    /// before another view's default.
    pub fn configured<'a>(set: impl Fn(&str) -> Option<&'a str>) -> (Self, Vec<String>) {
        let mut prefixes = Self(std::array::from_fn(|_| None));
        let mut warnings = Vec::new();
        let mut defaults = Vec::new();
        for (i, view) in VIEWS.iter().enumerate() {
            let name = view.name;
            let problem = match set(name) {
                Some("") => continue,
                Some(_) if view.kind == Kind::Root => "root has no prefix; it is ignored".into(),
                Some(prefix) if prefix != "=" && !typeable(prefix) => {
                    format!("prefix {prefix:?} cannot be typed; it is ignored")
                }
                Some(prefix) => match prefixes.owner(prefix) {
                    Some(owner) => format!(
                        "prefix {} belongs to the {} view; it is ignored",
                        typed(prefix),
                        owner.name
                    ),
                    None => {
                        prefixes.0[i] = Some(prefix.into());
                        continue;
                    }
                },
                None => {
                    defaults.push(i);
                    continue;
                }
            };
            warnings.push(format!("views.{name}: {problem}"));
            defaults.push(i);
        }
        for i in defaults {
            let Some(prefix) = VIEWS[i].prefix else {
                continue;
            };
            match prefixes.owner(prefix) {
                Some(owner) => warnings.push(format!(
                    "views.{}: its prefix {} is now the {} view's; set another, or \"\" for none",
                    VIEWS[i].name,
                    typed(prefix),
                    owner.name
                )),
                None => prefixes.0[i] = Some(prefix.into()),
            }
        }
        (prefixes, warnings)
    }

    fn position(&self, prefix: &str) -> Option<usize> {
        self.0.iter().position(|p| p.as_deref() == Some(prefix))
    }

    /// The view `prefix` opens.
    pub fn owner(&self, prefix: &str) -> Option<&'static View> {
        self.position(prefix).map(|i| &VIEWS[i])
    }

    /// The prefix of `VIEWS[view]`, without the colon.
    pub fn get(&self, view: usize) -> Option<&str> {
        self.0[view].as_deref()
    }

    /// The prefix of `VIEWS[view]` as typed: `a:`, or `=`.
    pub fn typed(&self, view: usize) -> Option<String> {
        self.get(view).map(typed)
    }

    /// A view's prefix at the start of `query`: the view and the rest of the
    /// query, without the space after the colon. Anything else is plain text.
    pub fn split<'q>(&self, query: &'q str) -> Option<(usize, &'q str)> {
        if let Some(rest) = query.strip_prefix('=')
            && let Some(view) = self.position("=")
        {
            return Some((view, rest.trim_start()));
        }
        let (prefix, rest) = query.split_once(':')?;
        let view = self.position(prefix)?;
        Some((view, rest.strip_prefix(' ').unwrap_or(rest)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_match_exactly_at_the_start() {
        let prefixes = Prefixes::default();
        let split_prefix = |query| prefixes.split(query);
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

    fn configured(set: &[(&str, &'static str)]) -> (Prefixes, Vec<String>) {
        Prefixes::configured(|name| set.iter().find(|(n, _)| *n == name).map(|(_, p)| *p))
    }

    #[test]
    fn prefixes_are_configurable() {
        let view = |name| index(name).unwrap();
        // Two swapped, one removed, and the calculator's as a word.
        let (prefixes, warnings) = configured(&[
            ("apps", "f"),
            ("files", "a"),
            ("emoji", ""),
            ("calc", "calc"),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(prefixes.split("f: fire"), Some((view("apps"), "fire")));
        assert_eq!(prefixes.split("a: fire"), Some((view("files"), "fire")));
        assert_eq!(prefixes.split("e: smile"), None);
        assert_eq!(prefixes.split("=2+2"), None);
        assert_eq!(prefixes.split("calc: 2+2"), Some((view("calc"), "2+2")));
        assert_eq!(prefixes.typed(view("calc")).as_deref(), Some("calc:"));
        assert_eq!(prefixes.typed(view("emoji")), None);
        assert_eq!(prefixes.split("c: x"), Some((view("clipboard"), "x")));
    }

    #[test]
    fn a_set_prefix_takes_another_views_default() {
        let (prefixes, warnings) = configured(&[("translate", "a")]);
        assert_eq!(prefixes.owner("a").unwrap().name, "translate");
        assert_eq!(prefixes.get(index("apps").unwrap()), None);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("views.apps: its prefix a: "));
    }

    #[test]
    fn a_wrong_prefix_leaves_the_default() {
        let (prefixes, warnings) = configured(&[
            ("root", "r"),
            ("apps", "x y"),
            ("files", "!f"),
            ("clipboard", "v"),
            ("weather", "v"),
        ]);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert_eq!(prefixes.owner("r").map(|v| v.name), None);
        for (prefix, name) in [
            ("a", "apps"),
            ("f", "files"),
            ("v", "clipboard"),
            ("w", "weather"),
        ] {
            assert_eq!(prefixes.owner(prefix).unwrap().name, name);
        }
    }
}
