//! What the editing keys change in Markdown: styles, tasks and lists. All
//! positions are bytes.

use super::source::{Item, is_fence, run};
use std::ops::Range;

/// `insert` in place of `range`, after which `select` is selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub insert: String,
    pub select: Range<usize>,
}

impl Edit {
    /// The same edit of `text`, without what it only replaces with itself.
    pub fn shortened(mut self, text: &str) -> Self {
        let same = |(old, new): &(char, char)| old == new;
        let size = |chars: &mut dyn Iterator<Item = (char, char)>| -> usize {
            chars.take_while(same).map(|(c, _)| c.len_utf8()).sum()
        };
        let old = &text[self.range.clone()];
        let head = size(&mut old.chars().zip(self.insert.chars()));
        let (old, new) = (&old[head..], &self.insert[head..]);
        let tail = size(&mut old.chars().rev().zip(new.chars().rev()));
        self.insert = new[..new.len() - tail].into();
        self.range = self.range.start + head..self.range.end - tail;
        self
    }
}

/// Puts `marker` (`**`, `*`, `~~` or a backtick) around what is `selected`, or
/// takes it away.
pub fn toggle_style(text: &str, selected: Range<usize>, marker: &str) -> Edit {
    let c = marker.chars().next().unwrap_or_default();
    // `***` is both `**` and `*`.
    let has = |markers: usize| match marker {
        "*" => markers % 2 == 1,
        _ => markers >= marker.len(),
    };
    // Spaces inside the markers would undo them.
    let part = &text[selected.clone()];
    let from = selected.start + part.len() - part.trim_start().len();
    let to = (selected.start + part.trim_end().len()).max(from);
    let part = &text[from..to];
    let ends = |before: &str, after: &str| run(before.chars().rev(), c).min(run(after.chars(), c));
    let inside = run(part.chars(), c).min(run(part.chars().rev(), c));
    let n = marker.len();
    let (range, insert, start) = if has(ends(&text[..from], &text[to..])) {
        (from - n..to + n, part.to_string(), from - n)
    } else if has(inside) && part.len() > 2 * inside {
        (from..to, part[n..part.len() - n].to_string(), from)
    } else {
        (from..to, format!("{marker}{part}{marker}"), from + n)
    };
    let len = insert.len() - if start > from { 2 * n } else { 0 };
    Edit {
        range,
        insert,
        select: start..start + len,
    }
}

/// The lines that `selected` touches.
fn lines(text: &str, selected: &Range<usize>) -> Range<usize> {
    let start = text[..selected.start].rfind('\n').map_or(0, |n| n + 1);
    let last = &text[selected.end..];
    start..selected.end + last.find('\n').unwrap_or(last.len())
}

/// `change` made to the start of each line that `selected` touches. The same
/// text stays selected.
fn change_lines(
    text: &str,
    selected: Range<usize>,
    change: impl Fn(&str) -> Option<String>,
) -> Edit {
    let range = lines(text, &selected);
    let changed: Vec<String> = text[range.clone()]
        .split('\n')
        .map(|line| change(line).unwrap_or_else(|| line.into()))
        .collect();
    let insert = changed.join("\n");
    // As far from the ends of their lines as before, if these are that long.
    let first = lines(text, &(selected.start..selected.start)).end - selected.start;
    let start = range.start + changed[0].len().saturating_sub(first);
    let last = changed.last().map_or(0, String::len);
    let end = last.saturating_sub(range.end - selected.end);
    let end = range.start + insert.len() - last + end;
    Edit {
        range,
        insert,
        select: start..end.max(start),
    }
}

/// Makes the lines `selected` tasks, or ticks them off, or not again.
pub fn toggle_task(text: &str, selected: Range<usize>) -> Edit {
    let range = lines(text, &selected);
    let single = !text[range.clone()].contains('\n');
    let blank = |line: &str| line.trim().is_empty() && !single;
    let states = || {
        let lines = text[range.clone()].split('\n');
        lines
            .filter(|line| !blank(line))
            .map(|line| Item::read(line).and_then(|item| item.done))
    };
    let tasks = states().all(|done| done.is_some());
    let done = tasks && states().any(|done| done == Some(false));
    change_lines(text, selected, |line| {
        let item = Item::read(line).filter(|item| item.marker != ">");
        match item {
            _ if blank(line) => None,
            Some(item) if item.done.is_some() => {
                // Those that are tasks already stay as they are.
                let tick = if done { 'x' } else { ' ' };
                let at = item.indent.len() + item.marker.len() + 2;
                tasks.then(|| format!("{}{tick}{}", &line[..at], &line[at + 1..]))
            }
            Some(item) => {
                let (indent, marker) = (item.indent, item.marker);
                Some(format!("{indent}{marker} [ ] {}", &line[item.text..]))
            }
            None => Some(format!("- [ ] {}", line.trim_start())),
        }
    })
}

/// Whether the checkbox of a task is at `at`.
pub fn is_checkbox(text: &str, at: usize) -> bool {
    let line = lines(text, &(at..at));
    Item::read(&text[line.clone()]).is_some_and(|item| {
        let start = line.start + item.indent.len() + item.marker.len() + 1;
        item.done.is_some() && (start..=start + 3).contains(&at)
    })
}

/// Return at `at`: the next item of a list or a quote, or the end of it when
/// this one is empty. `None` where it only breaks the line.
pub fn new_line(text: &str, at: usize) -> Option<Edit> {
    let line = lines(text, &(at..at));
    let fences = text[..line.start].lines().filter(|line| is_fence(line));
    if fences.count() % 2 == 1 {
        return None;
    }
    let item = Item::read(&text[line.clone()])?;
    if at < line.start + item.text {
        return None;
    }
    if text[line.start + item.text..line.end].trim().is_empty() {
        return Some(Edit {
            select: line.start..line.start,
            range: line,
            insert: String::new(),
        });
    }
    let marker = match number(&item) {
        // `31. December` is no list.
        Some(n) if n > 1 && !follows(&text[..line.start], n - 1) => return None,
        Some(n) => format!("{}{}", n + 1, &item.marker[item.marker.len() - 1..]),
        None => item.marker.into(),
    };
    let task = if item.done.is_some() { "[ ] " } else { "" };
    let insert = format!("\n{}{marker} {task}", item.indent);
    let end = at + insert.len();
    Some(Edit {
        range: at..at,
        insert,
        select: end..end,
    })
}

fn number(item: &Item) -> Option<u32> {
    item.marker[..item.marker.len() - 1].parse().ok()
}

/// Whether `text` has an item with the number `wanted`.
fn follows(text: &str, wanted: u32) -> bool {
    let mut items = text.lines().rev().filter_map(Item::read);
    items.any(|item| number(&item) == Some(wanted))
}

/// Tab on items of a list: under the one before, or `back`. `None` elsewhere.
pub fn indent(text: &str, selected: Range<usize>, back: bool) -> Option<Edit> {
    let in_list = |line: &str| Item::read(line).filter(|item| item.marker != ">").is_some();
    let first = lines(text, &(selected.start..selected.start));
    if !in_list(&text[first]) {
        return None;
    }
    Some(change_lines(text, selected, |line| {
        let item = Item::read(line).filter(|item| item.marker != ">")?;
        let width = item.marker.len() + 1;
        if back {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            Some(line[spaces.min(width)..].into())
        } else {
            Some(format!("{}{line}", " ".repeat(width)))
        }
    }))
}

#[cfg(test)]
mod tests;
