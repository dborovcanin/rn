//! Markdown as it is typed: how each part of the source looks, and a line of it
//! without its markup. All positions are bytes.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};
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
    /// `[text](address)`, or only an address.
    Link,
    /// The text of a task that is ticked off.
    Done,
    /// What only says how the rest looks: `#`, `-`.
    Marker,
    /// The same of a task, `- [ ]`, or `[ ]` where it has a number.
    Task,
    /// The same around a part of a line: `**`, `` ` ``.
    Edge,
}

fn options() -> Options {
    Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// The parts of `text` that do not look plain; they can overlap.
pub fn looks(text: &str) -> Vec<(Range<usize>, Look)> {
    let mut looks = Vec::new();
    if text.len() > MOST_STYLED {
        return looks;
    }
    let line_end = |from: usize| text[from..].find('\n').map_or(text.len(), |n| from + n);
    let (mut line, mut in_line) = (line_end(0), 0);
    // Where the last item begins, and where the text of a link ends so far.
    let (mut item, mut label) = (0, None);
    for (event, range) in Parser::new_ext(text, options()).into_offset_iter() {
        if let Some(end) = label.as_mut().filter(|_| !matches!(event, Event::End(_))) {
            *end = range.end.max(*end);
        }
        let part = &text[range.clone()];
        // `markers` characters of markup at both ends.
        let mut inline = |look, markers: usize| {
            if range.start > line {
                (line, in_line) = (line_end(range.start), 0);
            }
            in_line += 1;
            if in_line > MOST_IN_LINE {
                return false;
            }
            looks.push((range.clone(), look));
            looks.push((range.start..range.start + markers, Look::Edge));
            looks.push((range.end - markers..range.end, Look::Edge));
            true
        };
        match event {
            Event::Start(Tag::Strong) => _ = inline(Look::Bold, 2),
            Event::Start(Tag::Emphasis) => _ = inline(Look::Italic, 1),
            Event::Start(Tag::Strikethrough) => {
                inline(Look::Strike, run(part.chars(), '~').min(2));
            }
            Event::Code(_) => _ = inline(Look::Code, run(part.chars(), '`')),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) if address(link_type, &dest_url).is_some() => {
                label = inline(Look::Link, 0).then_some(range.start + 1);
            }
            Event::End(TagEnd::Link) => {
                // Without a text nothing of it would be left to see.
                let end = label.take().filter(|end| *end > range.start + 1);
                if let Some(end) = end.filter(|end| text[*end..].starts_with([']', '>'])) {
                    looks.push((range.start..range.start + 1, Look::Edge));
                    looks.push((end..range.end, Look::Edge));
                }
            }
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
                item = from;
            }
            Event::TaskListMarker(done) => {
                let numbered = text[item..].starts_with(|c: char| c.is_ascii_digit());
                let start = if numbered { range.start } else { item };
                looks.push((start..range.end, Look::Task));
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
    let taken = looks.iter();
    let taken = taken.filter(|(_, look)| matches!(look, Look::Link | Look::Code));
    let taken: Vec<_> = taken.map(|(range, _)| range.clone()).collect();
    let mut bare = bare_addresses(text);
    bare.retain(|at| taken.iter().all(|r| r.end <= at.start || at.end <= r.start));
    if !bare.is_empty() {
        // `_` and `*` in an address are letters of it.
        let inside = |range: &Range<usize>| {
            let within = |at: &Range<usize>| at.start <= range.start && range.end <= at.end;
            bare.iter().any(within)
        };
        looks.retain(|(range, look)| {
            let inline = matches!(look, Look::Bold | Look::Italic | Look::Strike | Look::Edge);
            !(inline && inside(range))
        });
        looks.extend(bare.into_iter().map(|range| (range, Look::Link)));
    }
    looks
}

/// What a link to `target` opens, if a browser or a mail program can.
fn address(kind: LinkType, target: &str) -> Option<String> {
    let known = |scheme: &str| target.len() > scheme.len() && target.starts_with(scheme);
    match kind {
        LinkType::Email => Some(format!("mailto:{target}")),
        _ if ["https://", "http://", "mailto:"].into_iter().any(known) => Some(target.into()),
        _ => None,
    }
}

/// The web addresses in `text`, without what ends a sentence after them.
fn bare_addresses(text: &str) -> Vec<Range<usize>> {
    let (mut found, mut from) = (Vec::new(), 0);
    for line in text.split_inclusive('\n') {
        let mut end = 0;
        for (at, _) in line.match_indices("http").take(MOST_IN_LINE) {
            let rest = &line[at..];
            let scheme = ["https://", "http://"].into_iter();
            let Some(scheme) = scheme.into_iter().find(|s| rest.starts_with(s)) else {
                continue;
            };
            if at < end || line[..at].ends_with(char::is_alphanumeric) {
                continue;
            }
            let stop = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`');
            let mut url = &rest[..rest.find(stop).unwrap_or(rest.len())];
            while let Some(last) = url.chars().next_back() {
                let more = |close, open| url.matches(close).count() > url.matches(open).count();
                let extra = match last {
                    ')' => more(')', '('),
                    ']' => more(']', '['),
                    _ => ".,;:!?'*_~|\\".contains(last),
                };
                if !extra {
                    break;
                }
                url = &url[..url.len() - last.len_utf8()];
            }
            if url.len() > scheme.len() {
                end = at + url.len();
                found.push(from + at..from + end);
            }
        }
        from += line.len();
    }
    found
}

/// The address that the link at `at` opens.
pub fn link_at(text: &str, at: usize) -> Option<String> {
    let events = Parser::new_ext(text, options()).into_offset_iter();
    for (event, _) in events.filter(|(_, range)| range.contains(&at)) {
        match event {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => return address(link_type, &dest_url),
            Event::Code(_) | Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => return None,
            _ => {}
        }
    }
    let bare = bare_addresses(text).into_iter().find(|r| r.contains(&at));
    bare.map(|range| text[range].into())
}

/// Markup that says nothing that cannot be seen without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub at: Range<usize>,
    /// What it is an edge of, with all that is in: there it is needed.
    pub whole: Range<usize>,
    /// The letter that ticks a task off, or the space for it.
    pub tick: bool,
}

/// Each edge among `looks`, and the markup of each task.
pub fn edges(looks: &[(Range<usize>, Look)]) -> Vec<Edge> {
    let mut whole = 0..0;
    let mut edges = Vec::new();
    for (range, look) in looks {
        let mut push = |at, whole: &Range<usize>, tick| {
            let whole = whole.clone();
            edges.push(Edge { at, whole, tick });
        };
        match look {
            Look::Edge => push(range.clone(), &whole, false),
            Look::Task => {
                let tick = range.end - 2;
                push(range.start..tick, range, false);
                push(tick..tick + 1, range, true);
                push(tick + 1..range.end, range, false);
            }
            Look::Bold | Look::Italic | Look::Strike | Look::Code | Look::Link
                if range.start >= whole.end =>
            {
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
