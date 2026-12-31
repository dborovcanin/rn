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
        .map(|edge| (&text[edge.at], &text[edge.whole]))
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
    let markers = ["-", "-", "-", "1.", "> ", "> "];
    assert_eq!(parts(text, Look::Marker), markers);
    assert_eq!(parts(text, Look::Task), ["- [x]", "- [ ]"]);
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
fn the_markup_of_a_task_makes_way_for_a_checkbox() {
    let read = |text: &str| -> Vec<(String, bool)> {
        let edges = edges(&looks(text)).into_iter();
        let edges = edges.inspect(|edge| assert_eq!(&text[edge.whole.clone()], text.trim()));
        edges.map(|e| (text[e.at].to_string(), e.tick)).collect()
    };
    let parts = |parts: [&str; 3]| {
        let [open, tick, close] = parts.map(String::from);
        vec![(open, false), (tick, true), (close, false)]
    };
    // Also before there is a text.
    assert_eq!(read("- [ ] "), parts(["- [", " ", "]"]));
    assert_eq!(read("*  [x] "), parts(["*  [", "x", "]"]));
    assert!(read("- [ ]").is_empty() && read("- []").is_empty());
    let numbered = edges(&looks("12. [x] a"));
    assert_eq!((numbered[0].at.clone(), numbered.len()), (4..5, 3));
}

#[test]
fn links_are_found_with_what_they_open() {
    let text = "[a **b**](https://c.d/_e_ \"t\"), <https://f.g>, (see http://h.i/j_(k)_l). \
                `http://m` [n](o.p) [](http://q) **https://r.s/*t*u**";
    let links = [
        "[a **b**](https://c.d/_e_ \"t\")",
        "<https://f.g>",
        "[](http://q)",
        "http://h.i/j_(k)_l",
        "https://r.s/*t*u",
    ];
    assert_eq!(parts(text, Look::Link), links);
    assert_eq!(parts(text, Look::Italic), [""; 0]);
    let edges = edges(&looks(text));
    let edges: Vec<&str> = edges.iter().map(|e| &text[e.at.clone()]).collect();
    let expected = [
        "**",
        "**",
        "[",
        "](https://c.d/_e_ \"t\")",
        "<",
        ">",
        "`",
        "`",
        "**",
        "**",
    ];
    assert_eq!(edges, expected);
    let opens = |part: &str| link_at(text, text.find(part).unwrap());
    for (part, address) in [
        ("b**", "https://c.d/_e_"),
        ("f.g", "https://f.g"),
        ("j_(", "http://h.i/j_(k)_l"),
        ("t*u", "https://r.s/*t*u"),
    ] {
        assert_eq!(opens(part).as_deref(), Some(address), "{part}");
    }
    for none in ["see", "). ", "http://m", "n]("] {
        assert_eq!(opens(none), None, "{none}");
    }
    assert_eq!(link_at("<a@b.c>", 2).as_deref(), Some("mailto:a@b.c"));
    assert_eq!(link_at("```\nhttp://a\n```", 6), None);
    assert!(looks("http:// xhttp://a [a](javascript:b)").is_empty());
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
