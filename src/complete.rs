//! `rn complete <words>`: what can follow `rn <words>`, for the shell
//! completions in `assets/completions`. The daemon is neither asked nor
//! started.

use crate::quick::Target;
use crate::{config, help, query, quick, scripts, views};

type Candidate = (String, String);

const SIZE: (&str, &str) = ("--size", "the window's size this time, such as 1200x800");

/// A `word<TAB>about` line for each word that can come after `words`. What
/// is typed of it so far is for the shell to match.
pub fn text(words: &[&str]) -> String {
    let clean = |s: &str| s.replace(['\t', '\n'], " ");
    candidates(words)
        .iter()
        .map(|(word, about)| format!("{}\t{}\n", clean(word), clean(about)))
        .collect()
}

fn candidates(words: &[&str]) -> Vec<Candidate> {
    match words {
        [] => help::commands().map(own).collect(),
        [
            command @ ("toggle" | "open" | "run"),
            "--size",
            _,
            rest @ ..,
        ] => {
            let mut found = candidates(&[&[*command], rest].concat());
            found.retain(|(word, _)| word != SIZE.0);
            found
        }
        ["toggle" | "open"] => views::VIEWS
            .iter()
            .map(|v| (v.name, v.about))
            .chain([SIZE])
            .map(own)
            .collect(),
        ["run"] => scripts::Scripts::scan(&scripts::dir(), &Default::default())
            .list
            .into_iter()
            .map(|s| (s.name, s.title))
            .chain([own(SIZE)])
            .collect(),
        ["quick"] => quick::menus(&config::load().quick)
            .0
            .into_iter()
            .map(|m| (m.name, titles(&m.actions)))
            .collect(),
        ["clip"] => [
            ("status", "whether copies are recorded"),
            ("pause", "stop recording"),
            ("resume", "record again"),
            ("toggle", "pause or resume"),
        ]
        .map(own)
        .into(),
        ["dmenu", options @ ..] if !matches!(options.last(), Some(&("-p" | "-n"))) => [
            ("-p", "text shown in the empty field"),
            ("-n", "the menu's title"),
            ("--preview", "show the file each line names"),
        ]
        .map(own)
        .into(),
        ["query", rest @ ..] => after_query(rest),
        _ => Vec::new(),
    }
}

/// What a menu's actions are called: their titles, else what they open.
fn titles(actions: &[quick::Action]) -> String {
    let title = |action: &quick::Action| match (&action.title, &action.target) {
        (Some(title), _) => title.clone(),
        (_, Target::App(name) | Target::Script(name) | Target::Command(name)) => name.clone(),
    };
    actions.iter().map(title).collect::<Vec<_>>().join(", ")
}

/// The options and views of `rn query`; the text after the view is free.
fn after_query(mut words: &[&str]) -> Vec<Candidate> {
    loop {
        words = match words {
            ["--json", rest @ ..] | ["--limit", _, rest @ ..] => rest,
            [] => break,
            _ => return Vec::new(),
        };
    }
    let options = [
        ("--json", "a line of JSON for each result"),
        ("--limit", "the most results to print"),
    ];
    let views = query::views(&config::load()).into_iter().map(|view| {
        let about = views::index(&view.name).map(|i| views::VIEWS[i].about.into());
        (view.name, about.unwrap_or(view.title))
    });
    views.chain(options.map(own)).collect()
}

fn own((word, about): (&str, &str)) -> Candidate {
    (word.into(), about.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(before: &[&str]) -> Vec<String> {
        candidates(before)
            .into_iter()
            .map(|(word, _)| word)
            .collect()
    }

    #[test]
    fn commands_are_those_of_the_help() {
        assert_eq!(
            words(&[]),
            [
                "toggle", "open", "run", "quick", "dmenu", "clip", "query", "api", "index",
                "check", "reload", "daemon", "quit", "press", "type", "version", "help"
            ]
        );
    }

    #[test]
    fn only_words_with_a_known_set_are_completed() {
        assert!(words(&["open"]).contains(&"files".into()));
        for free in [
            &["open", "files"][..],
            &["query", "files"],
            &["query", "--limit"],
            &["dmenu", "-p"],
            &["quit"],
            &["open", "--size"],
            &["open", "--size", "1200x800", "files"],
            &["nonsense"],
        ] {
            assert!(words(free).is_empty(), "{free:?}");
        }
        let sized = words(&["toggle", "--size", "1200x800"]);
        assert!(sized.contains(&"files".into()) && !sized.contains(&"--size".into()));
        assert!(words(&["query", "--limit", "5", "--json"]).contains(&"files".into()));
        assert_eq!(words(&["dmenu", "-p", "Pick"]), ["-p", "-n", "--preview"]);
    }
}
