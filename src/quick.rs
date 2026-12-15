//! Quick actions: shortcuts to an app, a script or a command, in the named
//! menus of `[quick]` in the config. `rn quick <menu>` shows one, and the
//! key of an action runs it:
//!
//! ```toml
//! [[quick.power]]
//! key = "Shift+s"
//! title = "Shutdown"
//! command = "systemctl poweroff"
//! confirm = true
//! ```

use serde::Deserialize;

/// The icon of a command that names none.
const COMMAND_ICON: &str = "system-run";

/// A menu: its name in the config, and its actions in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub name: String,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub key: Option<Key>,
    /// Else the app's or the script's own; a command always has one.
    pub title: Option<String>,
    pub icon: Option<String>,
    pub target: Target,
    /// Asked about once more before it runs.
    pub confirm: bool,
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

/// The key of an action: a letter, with Shift or without, or any other
/// character as typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    char: char,
    shift: bool,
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
    confirm: bool,
}

impl Key {
    /// `s`, `Shift+s` or `S`, `?`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (shift, name) = match text.split_once('+') {
            Some((modifier, name)) if modifier.eq_ignore_ascii_case("shift") => (true, name),
            _ => (false, text),
        };
        let mut chars = name.chars();
        let (Some(char), None) = (chars.next(), chars.next()) else {
            return Err(format!("key {text:?} is not one character"));
        };
        if char.is_whitespace() || char.is_control() {
            return Err(format!("key {text:?} cannot be used"));
        }
        if char.is_alphabetic() {
            let shift = shift || char.is_uppercase();
            return Ok(Self {
                char: lower(char),
                shift,
            });
        }
        // Shift+1 types "!" on one layout and "'" on another.
        if shift {
            return Err(format!("key {text:?}: write the character it types"));
        }
        Ok(Self { char, shift })
    }

    /// Whether the key typing `char`, with Shift held or not, is this one.
    /// Caps Lock makes no difference.
    pub fn is(&self, char: char, shift: bool) -> bool {
        self.char == lower(char) && (self.shift == shift || !char.is_alphabetic())
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let shift = if self.shift { "Shift+" } else { "" };
        write!(f, "{shift}{}", self.char)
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
            confirm: entry.confirm,
        })
    }

    /// The icon to show, with `own` the app's or the script's.
    pub fn icon<'a>(&'a self, own: Option<&'a str>) -> &'a str {
        self.icon.as_deref().or(own).unwrap_or(COMMAND_ICON)
    }
}

impl Menu {
    /// The action of the key typing `char`.
    pub fn find(&self, char: char, shift: bool) -> Option<usize> {
        self.actions
            .iter()
            .position(|a| a.key.is_some_and(|k| k.is(char, shift)))
    }

    /// The name as a title: `power` as `Power`.
    pub fn title(&self) -> String {
        let mut chars = self.name.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    }
}

/// The menus of `[quick]`, and what was wrong with them. An action that
/// cannot be used is left out, and the others stay.
pub fn menus(table: &toml::Table) -> (Vec<Menu>, Vec<String>) {
    let (mut menus, mut warnings) = (Vec::new(), Vec::new());
    for (name, value) in table {
        let Some(entries) = value.as_array() else {
            warnings.push(format!("quick.{name}: write it as [[quick.{name}]]"));
            continue;
        };
        let mut menu = Menu {
            name: name.clone(),
            actions: Vec::new(),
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

    #[test]
    fn keys_tell_shift_apart_for_letters_only() {
        let key = |text| Key::parse(text).unwrap();
        assert!(key("s").is('s', false));
        assert!(!key("s").is('S', true));
        assert!(key("Shift+s").is('S', true));
        assert!(!key("shift+s").is('s', false));
        assert_eq!(key("S"), key("Shift+s"));
        // Caps Lock: the other case, without Shift.
        assert!(key("s").is('S', false));
        assert!(key("Shift+s").is('s', true));
        assert!(key("?").is('?', true));
        assert!(key("+").is('+', false));
        assert_eq!(key("S").to_string(), "Shift+s");
        for bad in ["", "ss", "Shift+", "Shift+1", "Ctrl+s", " "] {
            assert!(Key::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn menus_keep_the_order_and_find_actions_by_key() {
        let (menus, warnings) = read(
            "[[quick.power]]\nkey = \"s\"\ntitle = \"Suspend\"\ncommand = \"suspend\"\n\
             [[quick.power]]\nkey = \"S\"\ntitle = \"Off\"\ncommand = \"off\"\nconfirm = true\n\
             [[quick.main]]\napp = \"firefox.desktop\"\n\
             [[quick.main]]\nkey = \"t\"\nscript = \"text\"\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let names: Vec<_> = menus.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["main", "power"]);
        assert_eq!(menus[0].actions[0].target, Target::App("firefox".into()));
        assert_eq!(menus[0].find('t', false), Some(1));
        assert_eq!(menus[1].title(), "Power");
        assert_eq!(menus[1].find('s', false), Some(0));
        assert_eq!(menus[1].find('S', true), Some(1));
        assert_eq!(menus[1].find('x', false), None);
        assert!(menus[1].actions[1].confirm && !menus[1].actions[0].confirm);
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
             [[quick.a]]\ntitle = \"Type\"\ncommand = \"true\"\nconfirm = \"yes\"\n\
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
    fn empty_values_are_left_out() {
        let (menus, warnings) = read(
            "[[quick.a]]\ntitle = \"\"\ncommand = \"true\"\n\
             [[quick.a]]\ntitle = \"Blank\"\ncommand = \"  \"\n\
             [[quick.a]]\napp = \"\"\n\
             [[quick.a]]\napp = \".desktop\"\n\
             [[quick.a]]\nscript = \"\"\n\
             [[quick.a]]\napp = \"x\"\nicon = \"\"\n",
        );
        assert!(menus[0].actions.is_empty(), "{menus:?}");
        assert_eq!(warnings.len(), 6, "{warnings:?}");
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
