//! Quick actions: shortcuts to an app, a script or a command, in the named
//! menus of `[quick]` in the config. `rn quick <menu>` shows one, and the
//! key of an action runs it:
//!
//! ```toml
//! [quick.power]
//! icon = "system-shutdown"
//!
//! [[quick.power.actions]]
//! key = "Shift+s"
//! title = "Shutdown"
//! command = "systemctl poweroff"
//! warning = true
//! ```
//!
//! A menu with no settings of its own can be written as `[[quick.power]]`.

use serde::Deserialize;

/// The icon of a command that names none.
const COMMAND_ICON: &str = "system-run";
/// The icon of a menu that names none.
const MENU_ICON: &str = "view-list-symbolic";

/// A menu: its name in the config, and its actions in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub name: String,
    /// The name as a title: `power` as `Power`.
    pub title: String,
    pub icon: String,
    /// Listed in root search; `rn quick` opens it either way.
    pub enabled: bool,
    /// List script whose results follow the shortcuts.
    pub list: Option<String>,
    /// What its actions are called, to find it by and shown under its title.
    pub summary: String,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub key: Option<Key>,
    /// Else the app's or the script's own; a command always has one.
    pub title: Option<String>,
    pub icon: Option<String>,
    pub target: Target,
    /// A pop-up asks "Are you sure?" before it runs.
    pub warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A desktop entry's id, without `.desktop`.
    App(String),
    /// A script's name, as `rn check` lists it.
    Script(String),
    /// A shell command line.
    Command(String),
}

/// Ctrl with these moves in the list or edits the search field.
const CTRL_TAKEN: &str = "acjknpuvwxz";

/// The key of an action, with the modifiers held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    code: Code,
    ctrl: bool,
    alt: bool,
    shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// What the key types; a letter in lower case.
    Char(char),
    /// F1 to F12.
    Function(u8),
}

/// An action as the config has it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: Option<String>,
    title: Option<String>,
    icon: Option<String>,
    app: Option<String>,
    script: Option<String>,
    command: Option<String>,
    #[serde(default)]
    warning: bool,
}

impl Code {
    /// `F1` to `F12`.
    pub fn function(name: &str) -> Option<Self> {
        let number = name.strip_prefix(['F', 'f'])?.parse().ok()?;
        (1..=12).contains(&number).then_some(Self::Function(number))
    }
}

impl Key {
    /// The key pressed as `code`. Shift tells letters and function keys
    /// apart; any other character is typed with it or without, by layout.
    /// Caps Lock makes no difference.
    pub fn pressed(code: Code, ctrl: bool, alt: bool, shift: bool) -> Self {
        let (code, shift) = match code {
            Code::Char(c) => (Code::Char(lower(c)), shift && c.is_alphabetic()),
            Code::Function(_) => (code, shift),
        };
        Self {
            code,
            ctrl,
            alt,
            shift,
        }
    }

    /// `s`, `Shift+s` or `S`, `?`, `Ctrl+s`, `Alt+Shift+s`, `F5`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut name = text;
        while let Some((modifier, rest)) = name.split_once('+').filter(|(_, r)| !r.is_empty()) {
            match modifier.to_ascii_lowercase().as_str() {
                "ctrl" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                _ => break,
            }
            name = rest;
        }
        if let Some(code) = Code::function(name) {
            return Ok(Self::pressed(code, ctrl, alt, shift));
        }
        let mut chars = name.chars();
        let (Some(char), None) = (chars.next(), chars.next()) else {
            return Err(format!(
                "key {text:?} is not a character or F1 to F12, after any of Ctrl+, Alt+ and Shift+"
            ));
        };
        if char.is_whitespace() || char.is_control() {
            return Err(format!("key {text:?} cannot be used"));
        }
        // Shift+1 types "!" on one layout and "'" on another.
        if shift && !char.is_alphabetic() {
            return Err(format!("key {text:?}: write the character it types"));
        }
        if ctrl && !alt && CTRL_TAKEN.contains(lower(char)) {
            return Err(format!("key {text:?} is rn's own or the search field's"));
        }
        // Ctrl+S is how Ctrl+s is written everywhere; a bare S is typed.
        let shift = shift || char.is_uppercase() && !ctrl && !alt;
        Ok(Self::pressed(Code::Char(char), ctrl, alt, shift))
    }

    /// Whether the key could be text for the search field.
    pub fn types(&self) -> bool {
        matches!(self.code, Code::Char(_)) && !self.ctrl && !self.alt
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            f.write_str(if held { name } else { "" })?;
        }
        match self.code {
            Code::Char(char) => write!(f, "{char}"),
            Code::Function(number) => write!(f, "F{number}"),
        }
    }
}

fn lower(char: char) -> char {
    char.to_lowercase().next().unwrap_or(char)
}

impl Action {
    fn parse(value: &toml::Value) -> Result<Self, String> {
        let mut entry: Entry = value
            .clone()
            .try_into()
            .map_err(|e: toml::de::Error| e.message().to_string())?;
        // First, so that ".desktop" alone is seen to be empty.
        if let Some(app) = &mut entry.app
            && let Some(id) = app.strip_suffix(".desktop")
        {
            *app = id.into();
        }
        for (field, value) in [
            ("title", &entry.title),
            ("icon", &entry.icon),
            ("app", &entry.app),
            ("script", &entry.script),
            ("command", &entry.command),
        ] {
            if value.as_ref().is_some_and(|v| v.trim().is_empty()) {
                return Err(format!("{field} is empty"));
            }
        }
        let target = match (entry.app, entry.script, entry.command) {
            (Some(app), None, None) => Target::App(app),
            (None, Some(script), None) => Target::Script(script),
            (None, None, Some(command)) => Target::Command(command),
            _ => return Err("give one of app, script and command".into()),
        };
        if matches!(target, Target::Command(_)) && entry.title.is_none() {
            return Err("a command needs a title".into());
        }
        Ok(Self {
            key: entry.key.as_deref().map(Key::parse).transpose()?,
            title: entry.title,
            icon: entry.icon,
            target,
            warning: entry.warning,
        })
    }

    /// The icon to show, with `own` the app's or the script's.
    pub fn icon<'a>(&'a self, own: Option<&'a str>) -> &'a str {
        self.icon.as_deref().or(own).unwrap_or(COMMAND_ICON)
    }
}

impl Menu {
    /// The action of `key`.
    pub fn find(&self, key: Key) -> Option<usize> {
        self.actions.iter().position(|a| a.key == Some(key))
    }

    /// The key its uses are counted under.
    pub fn key(&self) -> String {
        format!("quick:{}", self.name)
    }

    /// The menu `name` before its actions are read.
    fn new(name: &str) -> Self {
        let mut chars = name.chars();
        let first = chars.next().into_iter().flat_map(char::to_uppercase);
        Self {
            name: name.into(),
            title: first.chain(chars).collect(),
            icon: MENU_ICON.into(),
            enabled: true,
            list: None,
            summary: String::new(),
            actions: Vec::new(),
        }
    }

    /// Takes the settings in `table` and returns its actions; a setting that
    /// cannot be used is told to `warn` and keeps its default.
    fn settings<'a>(
        &mut self,
        table: &'a toml::Table,
        mut warn: impl FnMut(String),
    ) -> &'a [toml::Value] {
        let mut actions: &[toml::Value] = &[];
        for (field, value) in table {
            match (field.as_str(), value) {
                ("icon", toml::Value::String(icon)) if !icon.trim().is_empty() => {
                    self.icon = icon.clone();
                }
                ("list", toml::Value::String(name)) if !name.trim().is_empty() => {
                    self.list = Some(name.clone());
                }
                ("enabled", toml::Value::Boolean(enabled)) => self.enabled = *enabled,
                ("actions", toml::Value::Array(list)) => actions = list,
                ("icon" | "enabled" | "list" | "actions", _) => {
                    warn(format!("{field} cannot be {value}; it is ignored"));
                }
                _ => warn(format!("there is no setting {field}; it is ignored")),
            }
        }
        actions
    }
}

impl crate::rank::Item for Menu {
    /// The title, which is what a row shows; `Menu::name` is the config's.
    #[allow(clippy::misnamed_getters)]
    fn name(&self) -> &str {
        &self.title
    }

    fn haystack(&self) -> &str {
        &self.summary
    }
}

/// The menus of `[quick]`, and what was wrong with them. An action that
/// cannot be used is left out, and the others stay.
pub fn menus(table: &toml::Table) -> (Vec<Menu>, Vec<String>) {
    let (mut menus, mut warnings) = (Vec::new(), Vec::new());
    for (name, value) in table {
        let mut menu = Menu::new(name);
        let entries = match value {
            toml::Value::Array(entries) => entries.as_slice(),
            toml::Value::Table(table) => {
                menu.settings(table, |text| warnings.push(format!("quick.{name}: {text}")))
            }
            _ => {
                warnings.push(format!("quick.{name}: write it as [quick.{name}]"));
                continue;
            }
        };
        for (i, entry) in entries.iter().enumerate() {
            let mut warn = |text: String| {
                let title = entry
                    .get("title")
                    .and_then(toml::Value::as_str)
                    .filter(|t| !t.trim().is_empty());
                let which = title.map_or_else(|| format!("action {}", i + 1), String::from);
                warnings.push(format!("quick.{name}: {which}: {text}"));
            };
            match Action::parse(entry) {
                Ok(mut action) => {
                    if let Some(key) = action.key
                        && menu.actions.iter().any(|a| a.key == Some(key))
                    {
                        warn(format!("key {key} is taken; it is ignored"));
                        action.key = None;
                    }
                    menu.actions.push(action);
                }
                Err(error) => warn(format!("{error}; it is left out")),
            }
        }
        if menu.actions.is_empty() {
            warnings.push(format!(
                "quick.{name}: no valid actions; the menu is left out"
            ));
            continue;
        }
        menus.push(menu);
    }
    (menus, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Vec<Menu>, Vec<String>) {
        menus(&crate::config::parse(text).unwrap().quick)
    }

    /// A character typed, with Shift or without.
    fn typed(char: char, shift: bool) -> Key {
        Key::pressed(Code::Char(char), false, false, shift)
    }

    #[test]
    fn keys_tell_shift_apart_for_letters_only() {
        let key = |text| Key::parse(text).unwrap();
        assert_eq!(key("s"), typed('s', false));
        assert_ne!(key("s"), typed('S', true));
        assert_eq!(key("shift+s"), typed('S', true));
        assert_eq!(key("S"), key("Shift+s"));
        // Caps Lock: the other case, without Shift.
        assert_eq!(key("s"), typed('S', false));
        assert_eq!(key("Shift+s"), typed('s', true));
        assert_eq!(key("?"), typed('?', true));
        assert_eq!(key("+"), typed('+', false));
        for bad in ["", "ss", "Shift+", "Shift+1", "Super+s", "F13", "F0", " "] {
            assert!(Key::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keys_take_ctrl_alt_and_function_keys() {
        let key = |text| Key::parse(text).unwrap();
        let s = Code::Char('s');
        assert_eq!(key("ctrl+s"), Key::pressed(s, true, false, false));
        assert_eq!(key("Ctrl+S"), key("Ctrl+s"));
        assert_eq!(key("Shift+Alt+s"), Key::pressed(s, false, true, true));
        assert_eq!(key("Alt++").to_string(), "Alt++");
        assert_eq!(key("Shift+alt+s").to_string(), "Alt+Shift+s");
        assert_eq!(key("shift+f5").to_string(), "Shift+F5");
        assert_ne!(key("F5"), key("Shift+F5"));
        assert!(key("s").types() && key("f").types() && key("?").types());
        assert!(!key("Alt+s").types() && !key("Ctrl+s").types() && !key("F5").types());
        for taken in ["Ctrl+c", "Ctrl+J", "Ctrl+Shift+z"] {
            assert!(Key::parse(taken).is_err(), "{taken:?}");
        }
        assert!(Key::parse("Ctrl+Alt+c").is_ok());
    }

    #[test]
    fn menus_keep_the_order_and_find_actions_by_key() {
        let (menus, warnings) = read(
            "[[quick.power]]\nkey = \"s\"\ntitle = \"Suspend\"\ncommand = \"suspend\"\n\
             [[quick.power]]\nkey = \"S\"\ntitle = \"Off\"\ncommand = \"off\"\nwarning = true\n\
             [[quick.main]]\napp = \"firefox.desktop\"\n\
             [[quick.main]]\nkey = \"t\"\nscript = \"text\"\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let names: Vec<_> = menus.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["main", "power"]);
        assert_eq!(menus[0].actions[0].target, Target::App("firefox".into()));
        assert_eq!(menus[0].find(typed('t', false)), Some(1));
        assert_eq!(menus[1].title, "Power");
        assert_eq!(menus[1].find(typed('s', false)), Some(0));
        assert_eq!(menus[1].find(typed('S', true)), Some(1));
        assert_eq!(menus[1].find(typed('x', false)), None);
        assert!(menus[1].actions[1].warning && !menus[1].actions[0].warning);
    }

    #[test]
    fn a_bad_action_leaves_the_rest() {
        let (menus, warnings) = read(
            "[window]\nwidth = 700\n\
             [quick]\nflat = 1\n\
             [[quick.a]]\ntitle = \"None\"\n\
             [[quick.a]]\napp = \"x\"\nscript = \"y\"\n\
             [[quick.a]]\ncommand = \"untitled\"\n\
             [[quick.a]]\ntitle = \"Typo\"\ncomand = \"true\"\n\
             [[quick.a]]\ntitle = \"Type\"\ncommand = \"true\"\nwarning = \"yes\"\n\
             [[quick.a]]\nkey = \"g\"\ntitle = \"Good\"\ncommand = \"true\"\n\
             [[quick.a]]\nkey = \"g\"\ntitle = \"Second\"\ncommand = \"true\"\n",
        );
        assert_eq!(warnings.len(), 7, "{warnings:?}");
        assert!(warnings[0].starts_with("quick.a: None: "), "{warnings:?}");
        assert!(warnings[1].starts_with("quick.a: action 2: "));
        assert_eq!(menus.len(), 1);
        let titles: Vec<_> = menus[0]
            .actions
            .iter()
            .filter_map(|a| a.title.as_deref())
            .collect();
        assert_eq!(titles, ["Good", "Second"]);
        assert_eq!(menus[0].actions[1].key, None);
    }

    #[test]
    fn a_menu_has_settings_of_its_own() {
        let (menus, warnings) = read(
            "[quick.full]\nicon = \"system-shutdown\"\nenabled = false\n\
             [[quick.full.actions]]\ntitle = \"Off\"\ncommand = \"off\"\n\
             [[quick.full.actions]]\napp = \"firefox\"\n\
             [[quick.short]]\nscript = \"text\"\n\
             [quick.wrong]\nicon = 1\nenabled = \"no\"\ncolour = \"red\"\n\
             [[quick.wrong.actions]]\nscript = \"text\"\n",
        );
        let [full, short, wrong] = menus.as_slice() else {
            panic!("{menus:?}");
        };
        assert_eq!(
            (full.icon.as_str(), full.enabled),
            ("system-shutdown", false)
        );
        assert_eq!((short.icon.as_str(), short.enabled), (MENU_ICON, true));
        // Mistakes in the settings keep their defaults, and the actions.
        assert_eq!((wrong.icon.as_str(), wrong.enabled), (MENU_ICON, true));
        assert_eq!(wrong.actions.len(), 1);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
    }

    #[test]
    fn empty_values_are_left_out() {
        let (menus, warnings) = read(
            "[[quick.a]]\ntitle = \"\"\ncommand = \"true\"\n\
             [[quick.a]]\ntitle = \"Blank\"\ncommand = \"  \"\n\
             [[quick.a]]\napp = \"\"\n\
             [[quick.a]]\napp = \".desktop\"\n\
             [[quick.a]]\nscript = \"\"\n\
             [[quick.a]]\napp = \"x\"\nicon = \"\"\n",
        );
        assert!(menus.is_empty(), "{menus:?}");
        assert!(warnings.last().unwrap().contains("no valid actions"));
        assert_eq!(warnings.len(), 7, "{warnings:?}");
        assert_eq!(
            warnings[0],
            "quick.a: action 1: title is empty; it is left out"
        );
        assert_eq!(
            warnings[1],
            "quick.a: Blank: command is empty; it is left out"
        );
    }
}
