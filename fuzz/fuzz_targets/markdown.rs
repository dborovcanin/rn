//! Any details of a planner item, with anything selected: what looks other
//! than plain is in the text, every edit can be made and selects what is
//! there, and ticking a task off twice leaves it as it was.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rn::markdown::edit::{self, Edit};
use rn::markdown::source;

fuzz_target!(|input: (u16, u16, &str)| {
    let (from, to, text) = input;
    let near = |at: u16| {
        let at = usize::from(at) % (text.len() + 1);
        (0..=at).rev().find(|at| text.is_char_boundary(*at)).unwrap()
    };
    let selected = near(from).min(near(to))..near(from).max(near(to));
    let looks = source::looks(text);
    for (range, _) in &looks {
        assert!(text.get(range.clone()).is_some(), "{range:?} of {text:?}");
    }
    for source::Edge { at, whole, .. } in source::edges(&looks) {
        let inside = whole.start <= at.start && at.end <= whole.end;
        assert!(inside, "{at:?} in {whole:?} of {text:?}");
    }
    text.lines().for_each(|line| assert!(!source::plain(line).contains('\n')));
    let made = |text: &str, edit: Edit| {
        let mut whole = text.to_string();
        whole.replace_range(edit.range.clone(), &edit.insert);
        let edit = edit.shortened(text);
        let mut text = text.to_string();
        text.replace_range(edit.range, &edit.insert);
        assert_eq!(text, whole);
        assert!(text.get(edit.select.clone()).is_some(), "{:?} of {text:?}", edit.select);
        (text, edit.select)
    };
    for marker in ["**", "*", "~~", "`"] {
        made(text, edit::toggle_style(text, selected.clone(), marker));
    }
    let edits = [
        edit::new_line(text, selected.start),
        edit::indent(text, selected.clone(), false),
        edit::indent(text, selected.clone(), true),
    ];
    edits.into_iter().flatten().for_each(|edit| drop(made(text, edit)));
    edit::is_checkbox(text, selected.start);
    // Once to have tasks only, all alike.
    let (tasks, selected) = made(text, edit::toggle_task(text, selected));
    let (alike, selected) = made(&tasks, edit::toggle_task(&tasks, selected));
    let (other, selected) = made(&alike, edit::toggle_task(&alike, selected));
    let (again, _) = made(&other, edit::toggle_task(&other, selected));
    assert_eq!(again, alike, "{text:?}");
});
