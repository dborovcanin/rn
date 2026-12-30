//! A reply's Markdown as the chat draws it: runs of text in Pango markup,
//! and code blocks apart, each in its own box.

pub mod edit;
pub mod source;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Pango markup: paragraphs, headings, lists, quotes.
    Text(String),
    /// A fenced or indented code block's text, as is, and its language.
    Code { lang: String, text: String },
}

/// Inline code's look: monospace on a faint grey that suits light and
/// dark themes alike.
const CODE_SPAN: &str = r##"<span font_family="monospace" bgcolor="#808080" bgalpha="20%">"##;

pub fn blocks(markdown: &str) -> Vec<Block> {
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut out = Vec::new();
    let mut text = String::new();
    let mut code: Option<(String, String)> = None;
    // Each open list: the next item's number, or None for bullets.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut quote = 0;
    // A table's start in `text` and its rows so far, each cell's markup.
    let mut table: Option<(usize, Vec<Vec<String>>)> = None;
    let mut row: Vec<String> = Vec::new();
    let mut cell_start = 0;
    let push_text = |text: &mut String, out: &mut Vec<Block>| {
        let trimmed = text.trim_end();
        if !trimmed.is_empty() {
            out.push(Block::Text(trimmed.to_string()));
        }
        text.clear();
    };
    for event in Parser::new_ext(markdown, options) {
        if let Some((_, body)) = code.as_mut() {
            match event {
                Event::Text(t) => body.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let (lang, body) = code.take().expect("open");
                    let text = body.strip_suffix('\n').unwrap_or(&body).to_string();
                    out.push(Block::Code { lang, text });
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                push_text(&mut text, &mut out);
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").into()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                code = Some((lang, String::new()));
            }
            Event::Start(Tag::Paragraph) if quote > 0 && lists.is_empty() => text.push_str("▎ "),
            Event::End(TagEnd::Paragraph) => {
                text.push_str(if lists.is_empty() { "\n\n" } else { "\n" })
            }
            Event::Start(Tag::Heading { level, .. }) => {
                let size = match level {
                    HeadingLevel::H1 => "x-large",
                    HeadingLevel::H2 => "large",
                    _ => "medium",
                };
                text.push_str(&format!(r#"<span size="{size}" weight="bold">"#));
            }
            Event::End(TagEnd::Heading(_)) => text.push_str("</span>\n\n"),
            Event::Start(Tag::BlockQuote(_)) => {
                quote += 1;
                text.push_str("<i>");
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                quote -= 1;
                trim_newlines(&mut text);
                text.push_str("</i>\n\n");
            }
            Event::Start(Tag::List(start)) => {
                if !lists.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                if lists.is_empty() {
                    trim_newlines(&mut text);
                    text.push_str("\n\n");
                }
            }
            Event::Start(Tag::Item) => {
                text.push_str(&"    ".repeat(lists.len().saturating_sub(1)));
                match lists.last_mut() {
                    Some(Some(n)) => {
                        text.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    _ => text.push_str("• "),
                }
            }
            Event::End(TagEnd::Item) if !text.ends_with('\n') => text.push('\n'),
            Event::TaskListMarker(done) => text.push_str(if done { "☑ " } else { "☐ " }),
            Event::Start(Tag::Emphasis) => text.push_str("<i>"),
            Event::End(TagEnd::Emphasis) => text.push_str("</i>"),
            Event::Start(Tag::Strong) => text.push_str("<b>"),
            Event::End(TagEnd::Strong) => text.push_str("</b>"),
            Event::Start(Tag::Strikethrough) => text.push_str("<s>"),
            Event::End(TagEnd::Strikethrough) => text.push_str("</s>"),
            Event::Start(Tag::Link { dest_url, .. }) => {
                text.push_str(&format!(r#"<a href="{}">"#, escape(&dest_url)));
            }
            Event::End(TagEnd::Link) => text.push_str("</a>"),
            Event::Start(Tag::Table(_)) => table = Some((text.len(), Vec::new())),
            Event::End(TagEnd::Table) => {
                if let Some((start, rows)) = table.take() {
                    text.truncate(start);
                    text.push_str(&aligned(&rows));
                    text.push_str("\n\n");
                }
            }
            Event::Start(Tag::TableHead) | Event::Start(Tag::TableRow) => row.clear(),
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => {
                if let Some((_, rows)) = table.as_mut() {
                    rows.push(std::mem::take(&mut row));
                }
            }
            Event::Start(Tag::TableCell) => cell_start = text.len(),
            Event::End(TagEnd::TableCell) => row.push(text.split_off(cell_start)),
            Event::Code(t) => {
                text.push_str(CODE_SPAN);
                text.push_str(&escape(&t));
                text.push_str("</span>");
            }
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) => text.push_str(&escape(&t)),
            Event::SoftBreak => text.push(' '),
            Event::HardBreak => text.push('\n'),
            Event::Rule => text.push_str("──────────\n\n"),
            _ => {}
        }
    }
    // A code block still being written shows as far as it came.
    if let Some((lang, body)) = code {
        push_text(&mut text, &mut out);
        out.push(Block::Code {
            lang,
            text: body.trim_end_matches('\n').to_string(),
        });
    }
    push_text(&mut text, &mut out);
    out
}

/// Rows in monospace, each column as wide as its widest cell; the first
/// row, the header, in bold.
fn aligned(rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            let width = visible_len(cell);
            match widths.get_mut(i) {
                Some(w) => *w = (*w).max(width),
                None => widths.push(width),
            }
        }
    }
    let lines: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(n, row)| {
            let cells: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(i, cell)| {
                    let pad = widths[i] - visible_len(cell);
                    let cell = if n == 0 {
                        format!("<b>{cell}</b>")
                    } else {
                        cell.clone()
                    };
                    format!("{cell}{}", " ".repeat(pad))
                })
                .collect();
            cells.join("  │  ").trim_end().to_string()
        })
        .collect();
    format!(
        r#"<span font_family="monospace">{}</span>"#,
        lines.join("\n")
    )
}

/// How many characters markup shows: tags left out, an entity one.
fn visible_len(markup: &str) -> usize {
    let (mut n, mut in_tag, mut in_entity) = (0, false, false);
    for c in markup.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            '&' => {
                in_entity = true;
                n += 1;
            }
            ';' if in_entity => in_entity = false,
            _ if in_entity => {}
            _ => n += 1,
        }
    }
    n
}

fn trim_newlines(text: &mut String) {
    while text.ends_with('\n') {
        text.pop();
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(markdown: &str) -> String {
        match &blocks(markdown)[..] {
            [Block::Text(t)] => t.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn inline_styles_become_markup_and_text_is_escaped() {
        assert_eq!(
            text("a **b** *c* ~~d~~ <e> & f"),
            "a <b>b</b> <i>c</i> <s>d</s> &lt;e&gt; &amp; f"
        );
        assert!(text("run `ls -l`").contains(">ls -l</span>"));
        assert_eq!(
            text("[rn](https://x.y/?a=1&b=2)"),
            r#"<a href="https://x.y/?a=1&amp;b=2">rn</a>"#
        );
    }

    #[test]
    fn paragraphs_lists_and_headings() {
        assert_eq!(text("one\ntwo\n\nthree"), "one two\n\nthree");
        assert_eq!(text("- a\n- b\n\nafter"), "• a\n• b\n\nafter");
        assert_eq!(text("3. a\n4. b"), "3. a\n4. b");
        assert_eq!(text("- a\n  - b"), "• a\n    • b");
        assert_eq!(
            text("# Title"),
            r#"<span size="x-large" weight="bold">Title</span>"#
        );
        assert_eq!(text("> quoted"), "<i>▎ quoted</i>");
    }

    #[test]
    fn code_blocks_stand_apart_even_while_being_written() {
        let found = blocks("Try:\n\n```rust\nfn main() {}\n```\n\nDone.");
        assert_eq!(
            found,
            [
                Block::Text("Try:".into()),
                Block::Code {
                    lang: "rust".into(),
                    text: "fn main() {}".into()
                },
                Block::Text("Done.".into()),
            ]
        );
        let open = blocks("Try:\n\n```sh\nls <dir>\n");
        assert_eq!(
            open[1],
            Block::Code {
                lang: "sh".into(),
                text: "ls <dir>".into()
            }
        );
    }

    #[test]
    fn tables_line_up_their_cells() {
        let t = text("| a | bb |\n|---|---|\n| **long** | 2 |\n| &lt; | 3 |");
        assert!(
            t.contains("<b>a</b>     │  <b>bb</b>\n<b>long</b>  │  2\n&lt;     │  3"),
            "{t}"
        );
    }
}
