//! Preview data shared by frontends: a clipboard entry's, and the shape of
//! any other.

use super::{self as clipboard, Entry, Kind, Store};
use std::path::Path;

/// Text shown in the preview at most; the rest is cut.
const TEXT_MAX: usize = 64 << 10;

pub enum Body {
    Image(Option<image::RgbaImage>),
    Text(String),
    /// The icon of a file of this MIME type.
    Icon(String),
}

pub struct Content {
    pub body: Body,
    pub details: Vec<(&'static str, String)>,
    /// Columns the details are laid out in.
    pub columns: usize,
    /// Rows kept for them, used or not: the most any entry of the view has,
    /// so that the line above stays in place from one to the next.
    pub rows: usize,
}

/// Loads the preview for a history entry, including its display details.
pub fn read(data: &Path, entry: &Entry) -> Option<Content> {
    let store = Store::open_read_only(data)?;
    let mut details = Vec::new();
    let body = match entry.kind {
        Kind::Image => {
            let image = image::open(store.thumbnail(entry))
                .ok()
                .map(|i| i.into_rgba8());
            details.push((
                "Type",
                format!("Image ({})", entry.mime.trim_start_matches("image/")),
            ));
            let dimensions = match (entry.width, entry.height) {
                (Some(w), Some(h)) => format!("{w} × {h}"),
                _ => "N/A".into(),
            };
            details.push(("Dimensions", dimensions));
            Body::Image(image)
        }
        kind => {
            let (current, bytes) = store.content(entry.id).ok().flatten()?;
            if current.hash != entry.hash {
                return None;
            }
            let text = String::from_utf8_lossy(&bytes);
            let name = match kind {
                Kind::Link => "Link",
                Kind::File => "Files",
                _ => "Text",
            };
            details.push(("Type", name.into()));
            if kind == Kind::File {
                let paths = clipboard::uri_list_paths(&text);
                details.push(("Files", paths.len().to_string()));
                Body::Text(cut(&paths.join("\n"), TEXT_MAX))
            } else {
                details.push(("Characters", text.chars().count().to_string()));
                details.push(("Words", text.split_whitespace().count().to_string()));
                details.push(("Lines", text.lines().count().max(1).to_string()));
                Body::Text(cut(&text, TEXT_MAX))
            }
        }
    };
    let now = clipboard::now();
    details.push(("Size", clipboard::human_size(entry.size)));
    details.push(("Copied", clipboard::age_long(now - entry.used_at)));
    details.push(("Times copied", entry.uses.to_string()));
    let first = if entry.created_at != entry.used_at {
        clipboard::age_long(now - entry.created_at)
    } else {
        "N/A".into()
    };
    details.push(("First copied", first));
    if entry.pinned {
        details[0].1.push_str(" · Pinned");
    }
    Some(Content {
        body,
        details,
        columns: 2,
        rows: 4,
    })
}

/// At most `max` bytes of `text`, cut on a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &text[..end])
}
