//! `rn help`: the version, the commands and what the window can do. The
//! views come from `views::VIEWS`, so a new one is listed by itself.

use crate::ipc;
use crate::views::{self, Prefixes};
use std::fmt::Write;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const COMMANDS: &[(&str, &str)] = &[
    ("rn", "show or hide the window on root search"),
    ("rn toggle [--size WxH] [view]", "show or hide it on a view"),
    (
        "rn open [--size WxH] <view> [query]",
        "show a view with a query typed",
    ),
    (
        "rn run [--size WxH] <script> [args]",
        "open or run one of your scripts",
    ),
    ("rn quick <menu>", "show or hide a quick action menu"),
    (
        "<command> | rn dmenu [-p text] [-n title] [--preview]",
        "a menu of the command's lines; prints the one picked",
    ),
    (
        "rn clip [status | pause | resume | toggle]",
        "the clipboard history's recording",
    ),
    (
        "rn query [--json] [--limit N] <view> [text]",
        "search a view from the shell",
    ),
    (
        "rn api [data-dir]",
        "read-only JSON requests on stdin, for other programs",
    ),
    ("rn index", "rebuild the file index now"),
    (
        "rn check",
        "list views, prefixes, scripts and what is wrong",
    ),
    ("rn reload", "read the config and theme again, rescan apps"),
    ("rn daemon", "run the daemon here, to see its output"),
    ("rn quit", "stop the daemon"),
    ("rn press <key>, rn type <text>", "drive the shown window"),
    ("rn version", "this version and the running daemon's"),
    ("rn help", "this text"),
];

/// Each command's name and what it does, for `rn complete`.
pub fn commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    COMMANDS.iter().flat_map(|(usage, about)| {
        usage
            .split([',', '|'])
            .filter_map(|part| part.trim().strip_prefix("rn ")?.split(' ').next())
            .map(move |name| (name, *about))
    })
}

/// What root takes besides the views' prefixes.
const TYPED: &[(&str, &str)] = &[
    ("web:", "search the web; gh:, aw:, rs: and your own engines"),
    ("!", "run a command in your shell and show its output"),
    (":", "list every prefix, those of your scripts too"),
];

const KEYS: &[(&str, &str)] = &[
    ("Up, Down, Ctrl+J, Ctrl+K", "move"),
    ("Return", "open the selected result"),
    ("Alt+Return", "more actions for it"),
    (
        "Ctrl+Return",
        "a file's folder, text search in a folder, ! silently",
    ),
    (
        "Shift+Return",
        "a terminal there, or run the selected program",
    ),
    ("Ctrl+C", "copy the selected text, path or output"),
    ("Ctrl+P, Delete", "pin or remove a clipboard entry"),
    ("Ctrl+R", "after !: search your shell's history"),
    ("Right, End", "after !: take the suggested command"),
    ("Tab", "ask AI what is typed in root"),
    ("Backspace", "in an empty field: back to root"),
    ("Escape", "close"),
];

const FILES: &[(&str, &str)] = &[
    ("config.toml", "settings, web engines, quick action menus"),
    ("theme.toml", "font, colours, corners, icon theme"),
    ("scripts/", "executables that become rows and views"),
];

/// `rn version`: this program's version, and the running daemon's, which
/// stays the old one after an update until it is restarted.
pub fn version() -> String {
    describe(ipc::send(&ipc::Request::Version))
}

fn describe(daemon: Result<String, String>) -> String {
    let daemon = match daemon {
        Ok(running) if running == VERSION => format!("{running}, running"),
        Ok(running) if running.starts_with("error: ") => {
            "running, from before `rn version`; `rn quit` stops it".into()
        }
        Ok(running) => format!("{running}, running; `rn quit` stops it, for {VERSION} to start"),
        Err(error) if error == ipc::NOT_RUNNING => "not running".into(),
        Err(error) => format!("does not answer: {error}"),
    };
    format!("rn {VERSION}\ndaemon {daemon}\n")
}

/// `rn help`, `version` being what `version()` says and `prefixes` the
/// views' own.
pub fn text(version: &str, prefixes: &Prefixes) -> String {
    let mut out = format!(
        "{version}\n\
         A launcher for sway and other wlroots compositors: one search field for\n\
         apps, files, the clipboard history, calculations and more.\n"
    );
    section(&mut out, "Commands", COMMANDS);

    let mut typed: Vec<(String, &str)> = views::VIEWS
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let prefix = prefixes.typed(i).unwrap_or_default();
            (format!("{prefix:<5} {}", v.name), v.about)
        })
        .collect();
    typed.extend(TYPED.iter().map(|(p, about)| (p.to_string(), *about)));
    let typed: Vec<(&str, &str)> = typed.iter().map(|(p, a)| (p.as_str(), *a)).collect();
    section(
        &mut out,
        "Views, by the prefix typed in the window or by name",
        &typed,
    );

    section(&mut out, "Keys", KEYS);
    let dir = crate::dirs::config();
    let title = format!("Files in {}", crate::dirs::tilde(&dir.to_string_lossy()));
    section(&mut out, &title, FILES);
    let _ = writeln!(out, "\nMore: {}", env!("CARGO_PKG_REPOSITORY"));
    out
}

/// A titled table; what does not fit the first column gets its own line.
fn section(out: &mut String, title: &str, lines: &[(&str, &str)]) {
    const WIDTH: usize = 26;
    let _ = writeln!(out, "\n{title}");
    for (name, about) in lines {
        if name.len() > WIDTH {
            let _ = writeln!(out, "  {name}\n  {:WIDTH$}{about}", "");
        } else {
            let _ = writeln!(out, "  {name:WIDTH$}{about}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_lists_every_view_and_fits_a_terminal() {
        let prefixes = Prefixes::default();
        let help = text(&describe(Ok(VERSION.into())), &prefixes);
        assert!(help.starts_with(&format!("rn {VERSION}\ndaemon {VERSION}, running\n")));
        for (i, view) in views::VIEWS.iter().enumerate() {
            let prefix = prefixes.typed(i).unwrap_or_default();
            let line = format!("  {prefix:<6}{} ", view.name);
            assert!(
                help.lines()
                    .any(|l| l.starts_with(&line) && l.ends_with(view.about)),
                "{line:?} in {help}"
            );
        }
        // The config folder and the link are as long as they are.
        for line in help.lines().filter(|l| !l.contains('/')) {
            assert!(line.len() <= 80, "{line}");
        }
    }

    #[test]
    fn version_tells_an_old_or_missing_daemon() {
        assert!(describe(Ok("0.0.1".into())).contains("daemon 0.0.1, running; `rn quit`"));
        assert!(
            describe(Ok("error: unknown variant `version`".into()))
                .contains("daemon running, from before")
        );
        assert!(describe(Err(ipc::NOT_RUNNING.into())).ends_with("daemon not running\n"));
    }
}
