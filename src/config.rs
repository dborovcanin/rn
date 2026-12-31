//! `$XDG_CONFIG_HOME/rn/config.toml`. Every setting has a default, so the
//! file is optional and holds only what differs. Sections rn does not know
//! yet are ignored, so the config can run ahead of the binary.

use crate::views::{Kind, Prefixes, VIEWS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub files: Files,
    pub clipboard: Clipboard,
    pub footer: Footer,
    pub window: Window,
    /// Settings of single views, by name.
    pub views: BTreeMap<String, View>,
    pub web: Web,
    pub weather: Weather,
    pub translate: Translate,
    pub ai: Ai,
    pub shell: Shell,
    /// The quick action menus by name, read by `quick::menus`, which
    /// reports a mistake in one action and keeps the rest.
    pub quick: toml::Table,
}

impl Config {
    /// Which of `VIEWS` open as the search field alone until something is
    /// typed: as `[views.<name>]` says, else `[window] compact` for root and
    /// the view's own default for the rest.
    pub fn compact(&self) -> [bool; VIEWS.len()] {
        std::array::from_fn(|i| {
            let view = &VIEWS[i];
            let default = match view.kind {
                Kind::Root => self.window.compact,
                _ => !view.lists_when_empty,
            };
            let set = self.views.get(view.name).and_then(|v| v.compact);
            view.can_be_compact() && set.unwrap_or(default)
        })
    }

    /// The width and full height of each of `VIEWS`: as `[views.<name>]`
    /// says, else `[window]`.
    pub fn sizes(&self) -> [(i32, i32); VIEWS.len()] {
        std::array::from_fn(|i| {
            let set = self.views.get(VIEWS[i].name);
            (
                set.and_then(|v| v.width).unwrap_or(self.window.width),
                set.and_then(|v| v.height).unwrap_or(self.window.height),
            )
        })
    }

    /// The prefix of each view, as `[views.<name>] prefix` says or its
    /// default, and what is wrong with those set.
    pub fn prefixes(&self) -> (Prefixes, Vec<String>) {
        Prefixes::configured(|name| self.views.get(name)?.prefix.as_deref())
    }

    /// What else `[views]` asks for that rn does not do, for `rn check`.
    pub fn view_warnings(&self) -> Vec<String> {
        self.views
            .iter()
            .filter_map(|(name, set)| {
                let Some(view) = VIEWS.iter().find(|v| v.name == name) else {
                    return Some(format!("views.{name}: no such view"));
                };
                (set.compact == Some(true) && !view.can_be_compact())
                    .then(|| format!("views.{name}: always opens full; compact is ignored"))
            })
            .collect()
    }
}

/// `!` commands in root.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Shell {
    /// What runs them: "auto" for the login shell, "bash", "fish" or "zsh".
    pub program: String,
    /// Run with that shell's own config: aliases, functions, variables.
    pub config: bool,
    /// Search its history with Ctrl+R, and suggest commands from it.
    pub history: bool,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            program: "auto".into(),
            config: true,
            history: true,
        }
    }
}

/// The AI chat: which backend answers, and the backends by name.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Ai {
    pub default: String,
    pub backends: BTreeMap<String, AiBackend>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AiBackend {
    /// "codex" or "claude": the installed CLI, with its own login.
    #[serde(rename = "type")]
    pub kind: String,
    /// The executable; "codex" or "claude" on `PATH` without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The model and reasoning effort; the backend's own default without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Default for Ai {
    fn default() -> Self {
        let cli = |kind: &str| AiBackend {
            kind: kind.into(),
            ..AiBackend::default()
        };
        Self {
            default: "codex".into(),
            backends: [
                ("claude".to_string(), cli("claude")),
                ("codex".to_string(), cli("codex")),
            ]
            .into(),
        }
    }
}

/// The forecast from Open-Meteo, fetched in the background for the root
/// row and the `w:` view.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Weather {
    pub enabled: bool,
    /// The places to fetch, the first one home: the root row's, and the
    /// rest listed with it in `w:`. Each a name, looked up once with
    /// Open-Meteo's geocoding, or coordinates: `"43.94, 18.79"`.
    pub places: Vec<String>,
    /// "metric" (°C, km/h) or "imperial" (°F, mph).
    pub units: String,
}

impl Default for Weather {
    fn default() -> Self {
        Self {
            enabled: true,
            places: Vec::new(),
            units: "metric".into(),
        }
    }
}

/// The `l:` view: what it translates to.
#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Translate {
    /// Codes or names, as `translate::configured` knows them. Each gets a
    /// row, but the one the text is in.
    pub languages: Vec<String>,
}

impl Default for Translate {
    fn default() -> Self {
        Self {
            languages: vec!["en".into()],
        }
    }
}

/// Web search: `<prefix>: query` opens an engine's search page, `web:` the
/// default engine's.
#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Web {
    /// The `id` of the engine `web:` opens.
    pub default: String,
    pub engines: Vec<Engine>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Engine {
    pub id: String,
    pub name: String,
    /// The search page, with `{query}` where the query goes.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

impl Default for Web {
    fn default() -> Self {
        let engine = |id: &str, prefix: Option<&str>, name: &str, url: &str| Engine {
            id: id.into(),
            name: name.into(),
            url: url.into(),
            prefix: prefix.map(String::from),
        };
        Self {
            default: "ddg".into(),
            engines: vec![
                engine(
                    "ddg",
                    None,
                    "DuckDuckGo",
                    "https://duckduckgo.com/?q={query}",
                ),
                engine(
                    "gh",
                    Some("gh"),
                    "GitHub",
                    "https://github.com/search?q={query}&type=repositories",
                ),
                engine(
                    "aw",
                    Some("aw"),
                    "Arch Wiki",
                    "https://wiki.archlinux.org/index.php?search={query}",
                ),
                engine(
                    "rs",
                    Some("rs"),
                    "docs.rs",
                    "https://docs.rs/releases/search?query={query}",
                ),
            ],
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Window {
    /// Dimensions in logical pixels. Compact mode uses only the width.
    pub width: i32,
    pub height: i32,
    /// Root shows the search field alone until something is typed. Off, it
    /// opens full, listing the apps and scripts used most. `[views]` sets it
    /// for the other views.
    pub compact: bool,
    /// Moving parts: the loading bar, and GTK's own animations. Off, the
    /// loading bar is a still line.
    pub animations: bool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            width: 960,
            height: 620,
            compact: true,
            animations: true,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct View {
    /// The search field alone until something is typed; the view's default
    /// without.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact: Option<bool>,
    /// Typed as `<prefix>:` in root to open the view, "" for none; the
    /// view's default without.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// As in `[window]`, and as set there without.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Footer {
    /// The clock's format in GLib's `g_date_time_format` codes (strftime's,
    /// such as "%H:%M" or "%l:%M %p"); "" hides the clock.
    pub time_format: String,
    /// The footer's date and the calendar selection date in the same codes. An
    /// empty format uses ISO.
    pub date_format: String,
    /// Today's date in the footer, after the time.
    pub show_date: bool,
}

impl Default for Footer {
    fn default() -> Self {
        Self {
            time_format: "%H:%M".into(),
            date_format: "%a, %b %-d, %Y".into(),
            show_date: true,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Files {
    /// Directories to index; `~` is the home directory.
    pub dirs: Vec<String>,
    /// Names (any directory or file so named) or paths (with a `/`) to skip,
    /// on top of the built-in list.
    pub exclude: Vec<String>,
    /// How often the daemon rebuilds the index.
    pub rescan_minutes: u64,
    /// Folder sizes the files view remembers; 0 for no limit.
    pub folder_sizes: usize,
    /// The terminal Shift+Return starts in a folder: a command and its
    /// arguments, run in that folder.
    pub terminal: String,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            dirs: vec!["~".into()],
            exclude: Vec::new(),
            rescan_minutes: 30,
            folder_sizes: 1000,
            terminal: "foot".into(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Clipboard {
    /// Whether the daemon watches the clipboard.
    pub enabled: bool,
    /// Fetch favicons for sites shown in the clipboard history.
    pub favicons: bool,
    /// Entries kept, pinned ones not counted; 0 for no limit.
    pub max_entries: usize,
    /// Total size kept, such as "200MB"; pinned entries not counted; "0"
    /// for no limit.
    pub max_total: String,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self {
            enabled: true,
            favicons: false,
            max_entries: 2000,
            max_total: "200MB".into(),
        }
    }
}

impl Clipboard {
    /// `max_total` in bytes; 0 for no limit or when it does not parse.
    pub fn max_total_bytes(&self) -> u64 {
        parse_size(&self.max_total).unwrap_or(0)
    }
}

/// "200MB", "1.5 GB", "512k", "1000" (bytes); units are powers of 1024.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return None,
    };
    (number >= 0.0).then_some((number * scale as f64) as u64)
}

/// The config file, or the defaults when it is missing; a file that does
/// not parse is reported and the defaults are used.
pub fn load() -> Config {
    let path = crate::dirs::config().join("config.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).unwrap_or_else(|error| {
            eprintln!("rn: {}: {error}; using the defaults", path.display());
            Config::default()
        }),
        Err(_) => Config::default(),
    }
}

pub fn parse(text: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
    if config.window.width <= 0 || config.window.height <= 0 {
        return Err("[window] width and height must be positive".into());
    }
    for (name, view) in &config.views {
        if [view.width, view.height].iter().flatten().any(|n| *n <= 0) {
            return Err(format!("[views.{name}] width and height must be positive"));
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// config.example.toml holds every setting, each at its default.
    #[test]
    fn the_example_config_is_complete_and_at_the_defaults() {
        let example: toml::Table = toml::from_str(include_str!("../config.example.toml")).unwrap();
        let defaults: toml::Table =
            toml::from_str(&toml::to_string(&Config::default()).unwrap()).unwrap();
        assert_eq!(example, defaults);
    }

    #[test]
    fn missing_settings_take_the_defaults() {
        let config = parse("[files]\nexclude = [\"Music\"]\n[ai]\ndefault = \"x\"\n").unwrap();
        assert_eq!(config.files.dirs, ["~"]);
        assert_eq!(config.files.exclude, ["Music"]);
        assert_eq!(config.clipboard.max_entries, 2000);
        assert_eq!(config.clipboard.max_total_bytes(), 200 << 20);
        assert_eq!(config.footer.time_format, "%H:%M");
        assert!(config.window.animations);
    }

    #[test]
    fn window_dimensions_must_be_positive() {
        assert!(parse("[window]\nwidth = 0\n").is_err());
        assert!(parse("[window]\nheight = -1\n").is_err());
        let error = parse("[views.files]\nheight = 0\n").unwrap_err();
        assert_eq!(error, "[views.files] width and height must be positive");
        assert!(parse("[views.files]\nwidth = -1\nheight = 400\n").is_err());
    }

    #[test]
    fn views_have_their_own_size_or_the_windows() {
        let size = |text: &str, view: &str| {
            let i = crate::views::index(view).unwrap();
            parse(text).unwrap().sizes()[i]
        };
        assert_eq!(size("", "calendar"), (960, 620));
        let set = "[window]\nwidth = 800\nheight = 600\n[views.calendar]\nwidth = 1200\n\
                   height = 800\n[views.calc]\nheight = 300\n[views.root]\nwidth = 700\n";
        assert_eq!(size(set, "calendar"), (1200, 800));
        assert_eq!(size(set, "calc"), (800, 300));
        assert_eq!(size(set, "root"), (700, 600));
        assert_eq!(size(set, "files"), (800, 600));
    }

    #[test]
    fn views_open_compact_as_set_or_by_default() {
        let compact = |text: &str| -> Vec<&str> {
            let compact = parse(text).unwrap().compact();
            let views = VIEWS.iter().zip(compact);
            views.filter(|(_, c)| *c).map(|(v, _)| v.name).collect()
        };
        assert_eq!(compact(""), ["root", "calc", "translate"]);
        assert_eq!(
            compact("[window]\ncompact = false\n"),
            ["calc", "translate"]
        );
        assert_eq!(
            compact("[views.apps]\ncompact = true\n[views.calc]\ncompact = false\n"),
            ["root", "apps", "translate"]
        );
        // Root's own setting is the closer one.
        assert_eq!(
            compact("[window]\ncompact = false\n[views.root]\ncompact = true\n"),
            ["root", "calc", "translate"]
        );
        assert_eq!(
            compact("[views.ai]\ncompact = true\n"),
            ["root", "calc", "translate"]
        );
    }

    #[test]
    fn views_that_cannot_be_set_are_warned_about() {
        let warnings = |text: &str| parse(text).unwrap().view_warnings();
        assert!(warnings("[views.apps]\ncompact = true\n").is_empty());
        assert!(warnings("[views.calendar]\ncompact = false\n").is_empty());
        assert_eq!(
            warnings("[views.calendar]\ncompact = true\n[views.app]\ncompact = true\n"),
            [
                "views.app: no such view",
                "views.calendar: always opens full; compact is ignored"
            ]
        );
    }

    #[test]
    fn view_prefixes_are_read() {
        let config = parse("[views.apps]\nprefix = \"app\"\n[views.emoji]\nprefix = \"\"\n");
        let (prefixes, warnings) = config.unwrap().prefixes();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(prefixes.owner("app").unwrap().name, "apps");
        assert!(prefixes.owner("a").is_none() && prefixes.owner("e").is_none());
        assert_eq!(parse("").unwrap().prefixes().0, Prefixes::default());
    }

    #[test]
    fn sizes_parse_with_and_without_units() {
        assert_eq!(parse_size("200MB"), Some(200 << 20));
        assert_eq!(parse_size("1.5 GB"), Some(3 << 29));
        assert_eq!(parse_size("512k"), Some(512 << 10));
        assert_eq!(parse_size("1000"), Some(1000));
        assert_eq!(parse_size("0"), Some(0));
        assert_eq!(parse_size("lots"), None);
        assert_eq!(parse_size("5 parsecs"), None);
    }
}
