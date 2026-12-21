//! Scripts: executables in `$XDG_CONFIG_HOME/rn/scripts/`. Each is a row in
//! root and in the `s:` view, described by `@` lines in a comment header
//! among its first 30 lines:
//!
//! ```text
//! # @title   Weather
//! # @mode    list
//! # @prefix  w
//! # @every   12h
//! ```
//!
//! Putting a script in the folder is all it takes; `rn run <name>` opens one
//! from a key binding, `<prefix>:` from the window.

use crate::rank::Item;
use crate::views;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Lines read for the header.
const HEADER_LINES: usize = 30;
/// At most this much of a script is read for its header.
const HEADER_BYTES: u64 = 8192;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// `@every` runs a script at most this often.
const EVERY_MIN: Duration = Duration::from_secs(60);

/// `$XDG_CONFIG_HOME/rn/scripts`.
pub fn dir() -> PathBuf {
    crate::dirs::config().join("scripts")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Run, hide the window; a notification only when it fails.
    Silent,
    /// Stdout shown as text.
    Output,
    /// Run once; each line a row, filtered by typing.
    List,
    /// Run on every key with the query; each line a row.
    Live,
}

/// An `@arg` field: `@arg dir "Directory" ~`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    pub name: String,
    pub placeholder: String,
    pub default: String,
}

impl Arg {
    pub fn is_directory(&self) -> bool {
        matches!(self.name.as_str(), "dir" | "directory")
    }
}

#[derive(Debug, Clone)]
pub struct Script {
    /// The file name without its extension: `rn run <name>`.
    pub name: String,
    pub path: PathBuf,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub mode: Mode,
    pub countdown: bool,
    /// Opens the script from the window as `<prefix>:`.
    pub prefix: Option<String>,
    pub args: Vec<Arg>,
    /// Listed in root search, not only in `s:`.
    pub root: bool,
    /// Searchable through `rn api`.
    pub api: bool,
    pub file_action: bool,
    /// For `silent` and `output`.
    pub timeout: Duration,
    /// Run in the background this often, and once when the daemon starts,
    /// as a silent script with failures only logged: fetching what other
    /// parts of rn read, such as currency rates.
    pub every: Option<Duration>,
    haystack: String,
}

impl Script {
    /// The script at `path`, or `None` when it is not an executable file.
    pub fn load(path: &Path) -> Option<Self> {
        let file_name = path.file_name()?.to_str()?;
        if file_name.starts_with('.') || file_name.ends_with('~') {
            return None;
        }
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
        let mut head = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(HEADER_BYTES)
            .read_to_end(&mut head)
            .ok()?;
        let name = match file_name.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() => stem,
            _ => file_name,
        };
        Some(Self::parse(name, path, &String::from_utf8_lossy(&head)))
    }

    /// A script named `name` with the header found in `text`.
    pub fn parse(name: &str, path: &Path, text: &str) -> Self {
        let mut script = Self {
            name: name.into(),
            path: path.into(),
            title: name.into(),
            subtitle: String::new(),
            icon: "utilities-terminal".into(),
            mode: Mode::Silent,
            countdown: false,
            prefix: None,
            args: Vec::new(),
            root: true,
            api: false,
            file_action: false,
            timeout: DEFAULT_TIMEOUT,
            every: None,
            haystack: String::new(),
        };
        let mut keywords = String::new();
        for (key, value) in text.lines().take(HEADER_LINES).filter_map(header_line) {
            match key {
                "title" if !value.is_empty() => script.title = value.into(),
                "subtitle" => script.subtitle = value.into(),
                "icon" if !value.is_empty() => script.icon = value.into(),
                "mode" => {
                    script.mode = match value {
                        "output" => Mode::Output,
                        "list" => Mode::List,
                        "live" => Mode::Live,
                        _ => Mode::Silent,
                    }
                }
                "prefix" if !value.is_empty() => script.prefix = Some(value.into()),
                "arg" => script.args.extend(parse_arg(value)),
                "keywords" => keywords = value.into(),
                "countdown" => script.countdown = yes(value),
                "root" => script.root = yes(value),
                "action" if value == "file" => script.file_action = true,
                "api" => script.api = yes(value),
                "every" => script.every = parse_duration(value).map(|d| d.max(EVERY_MIN)),
                "timeout" => {
                    if let Ok(seconds) = value.parse::<u64>() {
                        script.timeout = Duration::from_secs(seconds.max(1));
                    }
                }
                _ => {}
            }
        }
        script.haystack = format!("{} {} {}", script.subtitle, keywords, script.name);
        script
    }

    /// The stand-in for `rn dmenu`: a list whose rows come from stdin.
    pub fn dmenu(title: &str) -> Self {
        Self {
            title: title.into(),
            icon: "view-list-symbolic".into(),
            mode: Mode::List,
            root: false,
            ..Self::parse("dmenu", Path::new(""), "")
        }
    }

    /// The key its uses are counted under.
    pub fn key(&self) -> String {
        format!("script:{}", self.name)
    }

    /// The prefix as typed: `w:`.
    pub fn typed_prefix(&self) -> Option<String> {
        self.prefix.as_ref().map(|p| format!("{p}:"))
    }
}

impl Item for Script {
    /// The title, which is what a row shows; `Script::name` is the file's.
    #[allow(clippy::misnamed_getters)]
    fn name(&self) -> &str {
        &self.title
    }

    fn haystack(&self) -> &str {
        &self.haystack
    }
}

/// A row a `list` or `live` script prints: `label<TAB>subtitle<TAB>icon<TAB>value`.
/// Only the label is needed; the value is what `select` gets, the label
/// when missing. So plain `ls` output works as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRow {
    pub label: String,
    pub subtitle: String,
    pub icon: String,
    pub value: String,
    pub deadline: Option<i64>,
}

impl ScriptRow {
    pub fn parse(line: &str) -> Self {
        let mut parts = line.splitn(4, '\t').map(str::trim);
        let label = parts.next().unwrap_or_default().to_string();
        let subtitle = parts.next().unwrap_or_default().to_string();
        let icon = parts.next().unwrap_or_default().to_string();
        let value = match parts.next() {
            Some(value) if !value.is_empty() => value.to_string(),
            _ => label.clone(),
        };
        Self {
            label,
            subtitle,
            icon,
            value,
            deadline: None,
        }
    }
}

impl Item for ScriptRow {
    fn name(&self) -> &str {
        &self.label
    }

    fn haystack(&self) -> &str {
        &self.subtitle
    }
}

/// `# @key value`, after any comment marker: `#`, `//` or `--`.
fn header_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let rest = ["#", "//", "--"]
        .iter()
        .find_map(|marker| line.strip_prefix(marker))?;
    let rest = rest.trim_start_matches(['#', '/', '-']).trim_start();
    let rest = rest.strip_prefix('@')?;
    let (key, value) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    Some((key, value.trim()))
}

/// `name "Placeholder" default`; the placeholder and default are optional.
fn parse_arg(value: &str) -> Option<Arg> {
    let (name, rest) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start();
    let (placeholder, default) = match rest.strip_prefix('"').and_then(|r| r.split_once('"')) {
        Some((placeholder, default)) => (placeholder, default),
        None => ("", rest),
    };
    Some(Arg {
        name: name.into(),
        placeholder: if placeholder.is_empty() {
            name.into()
        } else {
            placeholder.into()
        },
        default: default.trim().into(),
    })
}

/// `90s`, `30m`, `12h`, `1d`; a bare number is seconds.
fn parse_duration(value: &str) -> Option<Duration> {
    let split = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let number: u64 = number.parse().ok()?;
    let seconds = match unit.trim() {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    };
    Some(Duration::from_secs(number.checked_mul(seconds)?))
}

fn yes(value: &str) -> bool {
    matches!(value, "yes" | "true" | "1" | "on")
}

/// Changes when a script in `dir` is added, removed, renamed or written:
/// the daemon compares it before showing the window, which is cheaper than
/// watching the folder for the few files it holds.
pub fn stamp(dir: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name(), e.metadata().ok()?)))
        .map(|(name, meta)| {
            (
                name,
                meta.len(),
                meta.modified().ok(),
                meta.permissions().mode(),
            )
        })
        .collect();
    entries.sort();
    entries.hash(&mut hasher);
    hasher.finish()
}

/// A prefix can be typed as `<prefix>:` and read back.
fn valid_prefix(prefix: &str) -> bool {
    !prefix.is_empty() && !prefix.contains(|c: char| c == ':' || c == '=' || c.is_whitespace())
}

/// The scripts of a folder, by name, and what was wrong with them.
#[derive(Debug, Default)]
pub struct Scripts {
    pub list: Vec<Script>,
    pub file_actions: Vec<Script>,
    pub warnings: Vec<String>,
}

impl Scripts {
    /// Every script in `dir`. A second script of the same name is left
    /// out; a prefix taken by a view or another script is dropped.
    pub fn scan(dir: &Path) -> Self {
        let mut found: Vec<Script> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Script::load(&entry.path()))
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
        Self::from_list(found)
    }

    pub fn from_list(found: Vec<Script>) -> Self {
        let mut scripts = Self::default();
        for mut script in found {
            if script.file_action {
                if matches!(script.mode, Mode::Silent | Mode::Output)
                    && script.every.is_none()
                    && script.args.is_empty()
                    && script.prefix.is_none()
                {
                    scripts.file_actions.push(script);
                } else {
                    scripts.warnings.push(format!("{}: file actions require silent or output mode without @arg, @prefix or @every",script.name));
                }
                continue;
            }
            if scripts.get(&script.name).is_some() {
                scripts.warnings.push(format!(
                    "{}: a script named {} is listed already",
                    script.path.display(),
                    script.name
                ));
                continue;
            }
            if let Some(prefix) = script.prefix.take() {
                let taken_by = views::VIEWS
                    .iter()
                    .find(|v| v.prefix == Some(prefix.as_str()))
                    .map(|v| format!("the {} view", v.name))
                    .or_else(|| {
                        scripts
                            .list
                            .iter()
                            .find(|s| s.prefix.as_deref() == Some(prefix.as_str()))
                            .map(|s| format!("the script {}", s.name))
                    });
                match taken_by {
                    _ if !valid_prefix(&prefix) => scripts.warnings.push(format!(
                        "{}: prefix {prefix:?} cannot be typed; it is ignored",
                        script.name
                    )),
                    Some(owner) => scripts.warnings.push(format!(
                        "{}: prefix {prefix}: belongs to {owner}; it is ignored",
                        script.name
                    )),
                    None => script.prefix = Some(prefix),
                }
            }
            scripts.list.push(script);
        }
        scripts
    }

    pub fn get(&self, name: &str) -> Option<&Script> {
        self.list.iter().find(|s| s.name == name)
    }

    /// The script whose prefix starts `query`, and the rest of the query
    /// without the space after the colon.
    pub fn split_prefix<'q>(&self, query: &'q str) -> Option<(usize, &'q str)> {
        let (prefix, rest) = query.split_once(':')?;
        let i = self
            .list
            .iter()
            .position(|s| s.prefix.as_deref() == Some(prefix))?;
        Some((i, rest.strip_prefix(' ').unwrap_or(rest)))
    }
}

/// The `@arg` values each script last ran with, so its fields show them next
/// time: `$XDG_STATE_HOME/rn/script-args`, `script<TAB>arg<TAB>value` a line.
#[derive(Debug, Default)]
pub struct ArgMemory {
    path: PathBuf,
    values: Vec<(String, String, String)>,
}

impl ArgMemory {
    pub fn path() -> PathBuf {
        crate::dirs::state().join("script-args")
    }

    /// What `path` holds; nothing when it cannot be read.
    pub fn load(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let values = text
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let script = parts.next()?.to_string();
                let arg = parts.next()?.to_string();
                Some((script, arg, parts.next()?.to_string()))
            })
            .collect();
        Self { path, values }
    }

    /// The value `script`'s `arg` last ran with, else its default: unexpanded,
    /// as the field shows it.
    pub fn value(&self, script: &Script, arg: &Arg) -> String {
        self.values
            .iter()
            .find(|(s, a, _)| *s == script.name && *a == arg.name)
            .map_or_else(|| arg.default.clone(), |(_, _, v)| v.clone())
    }

    /// Keeps `values`, one per `@arg` of `script`, and writes the file when
    /// any changed.
    pub fn remember(&mut self, script: &Script, values: &[String]) {
        let mut changed = false;
        for (arg, value) in script.args.iter().zip(values) {
            // A field holds one line; a pasted tab or newline would break
            // the file's.
            let value = value.replace(['\t', '\n', '\r'], " ");
            let found = self
                .values
                .iter_mut()
                .find(|(s, a, _)| *s == script.name && *a == arg.name);
            match found {
                Some((_, _, old)) if *old == value => {}
                Some((_, _, old)) => (*old, changed) = (value, true),
                None => {
                    self.values
                        .push((script.name.clone(), arg.name.clone(), value));
                    changed = true;
                }
            }
        }
        if changed && let Err(error) = self.save() {
            eprintln!("rn: {}: {error}", self.path.display());
        }
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text: String = self
            .values
            .iter()
            .map(|(s, a, v)| format!("{s}\t{a}\t{v}\n"))
            .collect();
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_values_are_remembered_per_script_in_a_file() {
        let dir = std::env::temp_dir().join(format!("rn-args-{}", std::process::id()));
        let path = dir.join("script-args");
        let text = script("text", "# @arg dir \"Directory\" ~\n# @arg glob\n");
        let other = script("other", "# @arg dir \"Directory\" /tmp\n");
        let mut memory = ArgMemory::load(path.clone());
        assert_eq!(memory.value(&text, &text.args[0]), "~");
        assert_eq!(memory.value(&text, &text.args[1]), "");
        memory.remember(&text, &["~/Projects".into(), "*.rs\tx".into()]);
        memory.remember(&other, &["/var".into()]);
        let memory = ArgMemory::load(path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(memory.value(&text, &text.args[0]), "~/Projects");
        assert_eq!(memory.value(&text, &text.args[1]), "*.rs x");
        assert_eq!(memory.value(&other, &other.args[0]), "/var");
    }

    fn script(name: &str, header: &str) -> Script {
        Script::parse(name, Path::new(name), header)
    }

    #[test]
    fn headers_read_after_any_comment_marker() {
        let s = script(
            "text-search",
            "#!/usr/bin/env bash\n\
             # @title  Search text\n\
             // @subtitle rg in a directory\n\
             -- @icon   system-search\n\
             # @mode   live\n\
             # @prefix t\n\
             # @arg    dir \"Directory\" ~\n\
             # @arg    glob\n\
             # @keywords grep rg\n\
             # @root   no\n\
             # @api    yes\n\
             # @timeout 5\n\
             echo '# @title not a header past the code'\n",
        );
        assert_eq!(s.title, "Search text");
        assert_eq!(s.subtitle, "rg in a directory");
        assert_eq!(s.icon, "system-search");
        assert_eq!(s.mode, Mode::Live);
        assert_eq!(s.prefix.as_deref(), Some("t"));
        assert_eq!(
            s.args,
            [
                Arg {
                    name: "dir".into(),
                    placeholder: "Directory".into(),
                    default: "~".into()
                },
                Arg {
                    name: "glob".into(),
                    placeholder: "glob".into(),
                    default: String::new()
                },
            ]
        );
        assert!(!s.root);
        assert!(s.api);
        assert_eq!(s.timeout, Duration::from_secs(5));
        assert_eq!(s.every, None);
        let every = |v: &str| script("x", &format!("# @every {v}\n")).every;
        assert_eq!(every("12h"), Some(Duration::from_secs(12 * 3600)));
        assert_eq!(every("1d"), Some(Duration::from_secs(86400)));
        assert_eq!(every("5s"), Some(EVERY_MIN));
        assert_eq!(every("often"), None);
        assert!(s.haystack().contains("grep rg"));
    }

    #[test]
    fn rows_are_tab_separated_with_the_label_as_default_value() {
        assert_eq!(
            ScriptRow::parse("Belgrade\t12°C, clear\tweather-clear\t44.8,20.5"),
            ScriptRow {
                label: "Belgrade".into(),
                subtitle: "12°C, clear".into(),
                icon: "weather-clear".into(),
                value: "44.8,20.5".into(),
                deadline: None,
            }
        );
        let plain = ScriptRow::parse("notes.txt");
        assert_eq!(
            (plain.label.as_str(), plain.value.as_str()),
            ("notes.txt", "notes.txt")
        );
        assert!(plain.subtitle.is_empty() && plain.icon.is_empty());
        assert_eq!(ScriptRow::parse("a\tb\t\t").value, "a");
        assert_eq!(ScriptRow::parse("a\t\t\tv\tw").value, "v\tw");
    }

    #[test]
    fn a_bare_script_takes_the_defaults() {
        let s = script("backup", "#!/bin/sh\nrsync -a ~ /mnt\n");
        assert_eq!(s.title, "backup");
        assert_eq!(s.mode, Mode::Silent);
        assert_eq!(s.prefix, None);
        assert!(s.root && !s.api);
        assert_eq!(s.timeout, DEFAULT_TIMEOUT);
        assert_eq!(s.key(), "script:backup");
    }

    #[test]
    fn taken_and_untypeable_prefixes_are_dropped() {
        let scripts = Scripts::from_list(vec![
            script("apps-too", "# @prefix a\n"),
            script("bad", "# @prefix x y\n"),
            script("weather", "# @prefix ci\n"),
            script("weather2", "# @prefix ci\n"),
            script("weather", "# @title Duplicate\n"),
        ]);
        let names: Vec<_> = scripts.list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["apps-too", "bad", "weather", "weather2"]);
        let prefixes: Vec<_> = scripts.list.iter().map(|s| s.prefix.as_deref()).collect();
        assert_eq!(prefixes, [None, None, Some("ci"), None]);
        assert_eq!(scripts.warnings.len(), 4, "{:?}", scripts.warnings);
        assert_eq!(scripts.split_prefix("ci: belgrade"), Some((2, "belgrade")));
        assert_eq!(scripts.split_prefix("ci:"), Some((2, "")));
        assert_eq!(scripts.split_prefix("x: y"), None);
    }

    #[test]
    fn only_visible_executable_files_are_scripts() {
        let dir = std::env::temp_dir().join(format!("rn-scripts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, mode: u32| {
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\n# @title T\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        write("weather.sh", 0o755);
        write("notes.txt", 0o644);
        write(".hidden", 0o755);
        write("weather.sh~", 0o755);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        let scripts = Scripts::scan(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<_> = scripts.list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["weather"]);
    }
}
