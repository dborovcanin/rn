use super::*;

/// `text` with what is selected between `[[` and `]]`, or `|` for the cursor.
fn read(marked: &str) -> (String, Range<usize>) {
    if let Some(at) = marked.find('|') {
        return (marked.replace('|', ""), at..at);
    }
    let (from, to) = (marked.find("[[").unwrap(), marked.find("]]").unwrap());
    let text = marked.replace("[[", "").replace("]]", "");
    (text, from..to - 2)
}

fn shown(before: &str, edit: Edit) -> String {
    let made = |edit: &Edit| {
        let mut text = before.to_string();
        text.replace_range(edit.range.clone(), &edit.insert);
        text
    };
    let mut text = made(&edit);
    let edit = edit.shortened(before);
    assert_eq!(made(&edit), text);
    if edit.select.is_empty() {
        text.insert(edit.select.start, '|');
    } else {
        text.insert_str(edit.select.end, "]]");
        text.insert_str(edit.select.start, "[[");
    }
    text
}

#[test]
fn styles_are_put_on_and_taken_off() {
    for (marker, off, on) in [
        ("**", "say [[žut]] now", "say **[[žut]]** now"),
        ("*", "say [[it]] now", "say *[[it]]* now"),
        ("~~", "[[a b]]", "~~[[a b]]~~"),
        ("`", "[[ls]]", "`[[ls]]`"),
        ("*", "**[[bold]]**", "***[[bold]]***"),
        ("**", "*[[slanted]]*", "***[[slanted]]***"),
        ("**", "say | now", "say **|** now"),
        ("*", "**|**", "***|***"),
    ] {
        let toggled = |marked: &str| {
            let (text, selected) = read(marked);
            shown(&text, toggle_style(&text, selected, marker))
        };
        assert_eq!(toggled(off), on, "{marker} on {off}");
        assert_eq!(toggled(on), off, "{marker} off {on}");
    }
    let bold = |marked: &str| {
        let (text, selected) = read(marked);
        shown(&text, toggle_style(&text, selected, "**"))
    };
    // Spaces stay outside; markers can be selected along.
    assert_eq!(bold("a[[ word ]]b"), "a **[[word]]** b");
    assert_eq!(bold("a [[**word**]] b"), "a [[word]] b");
}

#[test]
fn lines_become_tasks_and_are_ticked() {
    let toggled = |marked: &str| {
        let (text, selected) = read(marked);
        shown(&text, toggle_task(&text, selected))
    };
    assert_eq!(toggled("a\nmi|lk\nb"), "a\n- [ ] mi|lk\nb");
    assert_eq!(toggled("- [ ] mi|lk"), "- [x] mi|lk");
    assert_eq!(toggled("  1. [x] mi|lk"), "  1. [ ] mi|lk");
    assert_eq!(toggled("* mi|lk"), "* [ ] mi|lk");
    assert_eq!(toggled("a\n|"), "a\n- [ ] |");
    assert_eq!(toggled("|milk"), "- [ ] |milk");
    // Several lines become alike.
    let mixed = toggled("[[a\n\n- [x] b\n- c]]");
    assert_eq!(mixed, "- [ ] [[a\n\n- [x] b\n- [ ] c]]");
    assert_eq!(toggled(&mixed), "- [x] [[a\n\n- [x] b\n- [x] c]]");
    assert_eq!(toggled("a [[b]] c"), "- [ ] a [[b]] c");
    assert_eq!(toggled("[[- [x] a\n- [x] b]]"), "[[- [ ] a\n- [ ] b]]");

    let text = "x\n- [ ] milk [x]";
    let boxes: Vec<usize> = (0..=text.len())
        .filter(|at| is_checkbox(text, *at))
        .collect();
    assert_eq!(boxes, [4, 5, 6, 7]);
}

#[test]
fn return_and_tab_follow_a_list() {
    let entered = |marked: &str| {
        let (text, at) = read(marked);
        new_line(&text, at.start).map(|edit| shown(&text, edit))
    };
    for (before, after) in [
        ("- one|", "- one\n- |"),
        ("  * one| two", "  * one\n  * | two"),
        ("9. nine\n10. ten|", "9. nine\n10. ten\n11. |"),
        ("- [x] done|\nrest", "- [x] done\n- [ ] |\nrest"),
        ("> said|", "> said\n> |"),
        ("- one\n- |", "- one\n|"),
        ("- [ ] |", "|"),
        ("```\nx\n```\n- one|", "```\nx\n```\n- one\n- |"),
    ] {
        assert_eq!(entered(before).as_deref(), Some(after), "{before:?}");
    }
    for plain in [
        "text|",
        "|- one",
        "-|",
        "```\n- one|",
        "-5 degrees|",
        "31. December|",
    ] {
        assert_eq!(entered(plain), None, "{plain:?}");
    }
    let tabbed = |marked: &str, back| {
        let (text, selected) = read(marked);
        indent(&text, selected, back).map(|edit| shown(&text, edit))
    };
    assert_eq!(tabbed("- a\n- b|", false).as_deref(), Some("- a\n  - b|"));
    assert_eq!(
        tabbed("1. a\n2. b|", false).as_deref(),
        Some("1. a\n   2. b|")
    );
    assert_eq!(tabbed("- a\n  - b|", true).as_deref(), Some("- a\n- b|"));
    assert_eq!(tabbed("- b|", true).as_deref(), Some("- b|"));
    let both = tabbed("[[- a\ntext\n- b]]", false);
    assert_eq!(both.as_deref(), Some("  [[- a\ntext\n  - b]]"));
    assert_eq!(tabbed("te|xt", false), None);
}

/// Anything selected in every text of up to three of these parts: what an edit
/// selects is in the text, and in the same lines as before.
#[test]
fn what_is_selected_stays_in_its_lines() {
    let mut texts = vec![String::new()];
    let parts = ["\n", "- é", "  - x", "1. ", "[ ] ", "ž", " "];
    for _ in 0..3 {
        let longer = texts
            .iter()
            .flat_map(|text| parts.map(|p| format!("{text}{p}")));
        texts = longer.collect();
        for text in &texts {
            let at: Vec<usize> = (0..=text.len())
                .filter(|at| text.is_char_boundary(*at))
                .collect();
            let all = at.iter().flat_map(|a| at.iter().map(move |b| *a..*b));
            for selected in all.filter(|s| s.start <= s.end) {
                let edits = [
                    Some(toggle_task(text, selected.clone())),
                    indent(text, selected.clone(), false),
                    indent(text, selected.clone(), true),
                ];
                for edit in edits.into_iter().flatten() {
                    let mut made = text.clone();
                    made.replace_range(edit.range, &edit.insert);
                    let line = |text: &str, at| text[..at].matches('\n').count();
                    let of =
                        |text: &str, s: &Range<usize>| (line(text, s.start), line(text, s.end));
                    let (before, after) = (of(text, &selected), of(&made, &edit.select));
                    assert_eq!(after, before, "{text:?}, {selected:?}");
                }
            }
        }
    }
}

#[test]
fn an_edit_is_shortened_to_what_it_changes() {
    let short = |text: &str| {
        let edit = toggle_task(text, 0..0).shortened(text);
        (edit.range, edit.insert)
    };
    assert_eq!(short("- [ ] žuti **a**"), (3..4, "x".into()));
    assert_eq!(short("žuti"), (0..0, "- [ ] ".into()));
}
