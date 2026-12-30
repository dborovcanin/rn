use super::*;

/// Each part that looks like `look`.
fn parts(text: &str, look: Look) -> Vec<&str> {
    let looks = looks(text).into_iter();
    looks
        .filter(|(_, found)| *found == look)
        .map(|(range, _)| &text[range])
        .collect()
}

#[test]
fn the_source_looks_like_what_it_says() {
    let text = "# Žurka\n## Plan\n### Rest\na **b** *c* ~~d~~ `e` 2 * 3 * 4\n";
    assert_eq!(parts(text, Look::Title), ["# Žurka"]);
    assert_eq!(parts(text, Look::Heading), ["## Plan"]);
    assert_eq!(parts(text, Look::Subheading), ["### Rest"]);
    assert_eq!(parts(text, Look::Bold), ["**b**"]);
    assert_eq!(parts(text, Look::Italic), ["*c*"]);
    assert_eq!(parts(text, Look::Strike), ["~~d~~"]);
    assert_eq!(parts(text, Look::Code), ["`e`"]);
    assert_eq!(parts(text, Look::Marker), ["#", "##", "###"]);
    let edges = ["**", "**", "*", "*", "~~", "~~", "`", "`"];
    assert_eq!(parts(text, Look::Edge), edges);
}

#[test]
fn edges_belong_to_the_whole_of_what_they_are_in() {
    let text = "# a **b *c* `d`** e\n***f*** *g*\n```\n*h*\n```\n";
    let edges = edges(&looks(text)).into_iter();
    let edges: Vec<_> = edges
        .map(|(edge, whole)| (&text[edge], &text[whole]))
        .collect();
    let expected = [
        ("**", "**b *c* `d`**"),
        ("**", "**b *c* `d`**"),
        ("*", "**b *c* `d`**"),
        ("*", "**b *c* `d`**"),
        ("`", "**b *c* `d`**"),
        ("`", "**b *c* `d`**"),
        ("*", "***f***"),
        ("*", "***f***"),
        ("**", "***f***"),
        ("**", "***f***"),
        ("*", "*g*"),
        ("*", "*g*"),
    ];
    assert_eq!(edges, expected);
}

#[test]
fn lists_quotes_and_code_blocks_have_their_markers() {
    let text = "Bring:\n- one\n  - [x] two č\n  - [ ] three\n\n1. four\n\n> five\n> six\n";
    let markers = ["-", "-", "[x]", "-", "[ ]", "1.", "> ", "> "];
    assert_eq!(parts(text, Look::Marker), markers);
    assert_eq!(parts(text, Look::Done), ["two č"]);
    assert_eq!(parts(text, Look::Quote), ["> five\n> six\n"]);
    let text = "```sh\nls *a* *b*\n```\nafter\n\n~~~\nopen";
    assert_eq!(
        parts(text, Look::Code),
        ["```sh\nls *a* *b*\n```", "~~~\nopen"]
    );
    assert_eq!(parts(text, Look::Marker), ["```sh", "```", "~~~"]);
    assert!(parts(text, Look::Italic).is_empty());
    // The line above a list being begun does not turn into a heading.
    for text in ["Bring:\n-", "Bring:\n- ", "Bring:\n---"] {
        assert!(looks(text).is_empty(), "{text:?}");
    }
    assert!(looks(&"**a** ".repeat(20_000)).is_empty());
    let dense = "**a** ".repeat(500) + "\n*b*\n*c*";
    assert_eq!(parts(&dense, Look::Bold).len(), MOST_IN_LINE);
    assert_eq!(parts(&dense, Look::Italic), ["*b*", "*c*"]);
}

#[test]
fn a_line_is_told_without_its_markup() {
    for (line, expected) in [
        ("# Agenda", "Agenda"),
        ("  - **who** signs `x`", "• who signs x"),
        ("- [ ] invoice", "☐ invoice"),
        ("2. [x] ~~old~~ *new*", "☑ old new"),
        ("3) third", "3) third"),
        ("> said & <done>", "said & <done>"),
        ("Bring: 2 * 3, a_b_c", "Bring: 2 * 3, a_b_c"),
        ("---", ""),
        ("```rust", ""),
        ("- ", ""),
        ("", ""),
    ] {
        assert_eq!(plain(line), expected, "{line:?}");
    }
}
