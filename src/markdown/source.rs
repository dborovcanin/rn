//! Markdown as it is typed: how each part of the source looks, and a line of it
//! without its markup. All positions are bytes.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag};
use std::ops::Range;

/// Text longer than this is left plain: the window would not keep up with
/// typing, at 1 ms for each 1,000 characters.
const MOST_STYLED: usize = 16 << 10;
/// Bold and such parts of one line past these are left plain: GTK takes twice
/// as long for each when there are twice as many.
const MOST_IN_LINE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Look {
    Quote,
    /// Of the first level, the second, any other.
    Title,
    Heading,
    Subheading,
    Bold,
    Italic,
    Code,
    Strike,
    /// The text of a task that is ticked off.
    Done,
    /// What only says how the rest looks: `#`, `- [ ]`.
    Marker,
    /// The same around a part of a line: `**`, `` ` ``.
    Edge,
}

/// The parts of `text` that do not look plain; they can overlap.
pub fn looks(text: &str) -> Vec<(Range<usize>, Look)> {
    let mut looks = Vec::new();
    if text.len() > MOST_STYLED {
        return looks;
    }
    let line_end = |from: usize| text[from..].find('\n').map_or(text.len(), |n| from + n);
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let (mut line, mut in_line) = (line_end(0), 0);
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        let part = &text[range.clone()];
        // `markers` characters of markup at both ends.
        let mut inline = |look, markers: usize| {
            if range.start > line {
                (line, in_line) = (line_end(range.start), 0);
            }
            in_line += 1;
            if in_line > MOST_IN_LINE {
                return;
            }
            looks.push((range.clone(), look));
            looks.push((range.start..range.start + markers, Look::Edge));
            looks.push((range.end - markers..range.end, Look::Edge));
        };
        match event {
            Event::Start(Tag::Strong) => inline(Look::Bold, 2),
            Event::Start(Tag::Emphasis) => inline(Look::Italic, 1),
            Event::Start(Tag::Strikethrough) => inline(Look::Strike, run(part.chars(), '~').min(2)),
            Event::Code(_) => inline(Look::Code, run(part.chars(), '`')),
            // A line of `-` under a text makes that a heading too, which would
            // jump up for a moment whenever a list is begun.
            Event::Start(Tag::Heading { level, .. }) if part.starts_with('#') => {
                let look = match level {
                    HeadingLevel::H1 => Look::Title,
                    HeadingLevel::H2 => Look::Heading,
                    _ => Look::Subheading,
                };
                looks.push((range.start..line_end(range.start), look));
                let marker = run(part.chars(), '#');
                looks.push((range.start..range.start + marker, Look::Marker));
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                let end = range.start + part.trim_end().len();
                looks.push((range.start..end, Look::Code));
                let opening = line_end(range.start);
                looks.push((range.start..opening, Look::Marker));
                let last = text[..end].rfind('\n').map_or(0, |n| n + 1);
                if last > opening && is_fence(&text[last..end]) {
                    looks.push((last..end, Look::Marker));
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                looks.push((range.clone(), Look::Quote));
                let mut from = range.start;
                for line in part.split_inclusive('\n') {
                    let marker = line.len() - line.trim_start_matches([' ', '>']).len();
                    looks.push((from..from + marker, Look::Marker));
                    from += line.len();
                }
            }
            Event::Start(Tag::Item) => {
                let from = range.end - part.trim_start().len();
                let marker = text[from..].find(char::is_whitespace);
                let end = marker.map_or(line_end(from), |n| from + n);
                looks.push((from..end, Look::Marker));
            }
            Event::TaskListMarker(done) => {
                looks.push((range.clone(), Look::Marker));
                if done {
                    let end = line_end(range.end);
                    looks.push(((range.end + 1).min(end)..end, Look::Done));
                }
            }
            Event::Rule => looks.push((range, Look::Marker)),
            _ => {}
        }
    }
    looks.retain(|(range, _)| !range.is_empty());
    looks
}

/// Each edge among `looks`, and what it is an edge of, with all that is in:
/// away from there it says nothing that cannot be seen.
pub fn edges(looks: &[(Range<usize>, Look)]) -> Vec<(Range<usize>, Range<usize>)> {
    let mut whole = 0..0;
    let mut edges = Vec::new();
    for (range, look) in looks {
        match look {
            Look::Edge => edges.push((range.clone(), whole.clone())),
            Look::Bold | Look::Italic | Look::Strike | Look::Code if range.start >= whole.end => {
                whole = range.clone();
            }
            _ => {}
        }
    }
    edges
}

/// How many times `c` comes first.
pub(super) fn run(chars: impl Iterator<Item = char>, c: char) -> usize {
    chars.take_while(|found| *found == c).count()
}

pub(super) fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// `line` as it reads without markup, for a list or a notification.
pub fn plain(line: &str) -> String {
    let (prefix, rest) = match Item::read(line) {
        Some(item) => {
            let marker = match (item.done, item.marker) {
                (Some(true), _) => "☑ ",
                (Some(false), _) => "☐ ",
                (None, ">") => "",
                (None, "-" | "*" | "+") => "• ",
                (None, _) => &line[item.indent.len()..item.text],
            };
            (marker, &line[item.text..])
        }
        None => ("", line.trim_start()),
    };
    let mut text = String::new();
    for event in Parser::new_ext(rest, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => {
                text.push_str(&t);
            }
            _ => {}
        }
    }
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    format!("{prefix}{text}")
}

/// How a line of a list or a quote begins.
pub(super) struct Item<'a> {
    pub indent: &'a str,
    /// `-`, `1.` or `>`.
    pub marker: &'a str,
    /// Of a task: whether it is ticked off.
    pub done: Option<bool>,
    /// Where its text begins.
    pub text: usize,
}

impl<'a> Item<'a> {
    pub fn read(line: &'a str) -> Option<Self> {
        let rest = line.trim_start_matches([' ', '\t']);
        let indent = &line[..line.len() - rest.len()];
        let digits = run_of_digits(rest);
        let len = match rest.as_bytes().get(digits)? {
            b'-' | b'*' | b'+' | b'>' if digits == 0 => 1,
            b'.' | b')' if (1..=9).contains(&digits) => digits + 1,
            _ => return None,
        };
        let marker = &rest[..len];
        rest[len..].strip_prefix(' ')?;
        let mut text = indent.len() + len + 1;
        let done = match &line.as_bytes()[text..] {
            [b'[', tick, b']', b' ', ..] | [b'[', tick, b']'] if marker != ">" => match tick {
                b' ' => Some(false),
                b'x' | b'X' => Some(true),
                _ => None,
            },
            _ => None,
        };
        if done.is_some() {
            text = (text + 4).min(line.len());
        }
        Some(Self {
            indent,
            marker,
            done,
            text,
        })
    }
}

fn run_of_digits(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}

#[cfg(test)]
mod tests;
