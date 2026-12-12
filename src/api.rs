//! `rn api`: what rn holds, read by other programs. JSON request lines on
//! stdin, one JSON reply line each on stdout, a `png` reply followed by its
//! bytes. Read-only by construction: the stores are opened read-only and
//! nothing is fetched, launched, copied or written. DESIGN.md, Read-only API.
//!
//! The clipboard operations are Slate's clipboard-history protocol,
//! version 1, so Slate's canvas panel runs `rn api` as it is.

use crate::clipboard::{self, Entry, Kind, Store};
use crate::rank::Ranker;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub const VERSION: u64 = 1;
/// Entries in one `list` page.
const PAGE: usize = 50;
/// What Slate takes: text replies, and images.
const TEXT_MAX: usize = 1 << 20;
const IMAGE_MAX: usize = 16 << 20;
/// An entry's preview in a page.
const PREVIEW_MAX: usize = 500;

/// A reply: its JSON line, and the PNG after it for `png`.
pub struct Reply {
    pub line: Value,
    pub png: Vec<u8>,
}

impl Reply {
    fn json(line: Value) -> Self {
        Self {
            line,
            png: Vec::new(),
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self::json(json!({"result": "error", "message": message.into()}))
    }
}

/// Answers every request line of `input` until it closes. `data` is rn's
/// data directory; `recording` says whether the clipboard is recorded now.
pub fn serve(
    input: impl BufRead,
    mut output: impl Write,
    data: &Path,
    recording: impl Fn() -> bool,
) -> std::io::Result<()> {
    let mut api = Api {
        data: data.to_path_buf(),
        store: None,
        ranker: Ranker::default(),
    };
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(request) => api.answer(&request, &recording),
            Err(error) => Reply::error(format!("not a JSON request: {error}")),
        };
        writeln!(output, "{}", reply.line)?;
        output.write_all(&reply.png)?;
        output.flush()?;
    }
    Ok(())
}

struct Api {
    data: PathBuf,
    store: Option<Store>,
    ranker: Ranker,
}

impl Api {
    fn answer(&mut self, request: &Value, recording: &impl Fn() -> bool) -> Reply {
        if request["version"].as_u64() != Some(VERSION) {
            return Reply::error("unsupported protocol version");
        }
        match request["op"].as_str().unwrap_or("") {
            "hello" => Reply::json(json!({"result": "hello", "session": true})),
            "list" => self.list(
                request["query"].as_str().unwrap_or(""),
                request["before"].as_str(),
                recording(),
            ),
            "get" => self.get(request["id"].as_i64()),
            "thumbnail" => self.thumbnail(
                request["id"].as_i64(),
                request["max_size"].as_u64().unwrap_or(480).clamp(16, 4096) as u32,
            ),
            "search" => {
                let config = crate::config::load();
                let view = request["view"].as_str().unwrap_or(crate::views::ROOT);
                let query = request["query"].as_str().unwrap_or("");
                let limit = request["limit"]
                    .as_u64()
                    .unwrap_or(20)
                    .clamp(1, PAGE as u64);
                match crate::query::search(&config, &self.data, view, query, limit as usize) {
                    Ok(items) => Reply::json(json!({"result": "items", "items": items})),
                    Err(error) => Reply::error(error),
                }
            }
            "views" => {
                let views = crate::query::views(&crate::config::load());
                Reply::json(json!({"result": "views", "views": views}))
            }
            op => Reply::error(format!("unknown op {op:?}")),
        }
    }

    /// The clipboard store, opened on first use; opened again when it was
    /// missing, so a history started later is found.
    fn store(&mut self) -> Result<&Store, Reply> {
        if self.store.is_none() {
            self.store = Store::open_read_only(&self.data);
        }
        self.store
            .as_ref()
            .ok_or_else(|| Reply::error("no clipboard history yet"))
    }

    /// A page of entries: by the sort key without a query, from the cursor;
    /// by match with one, from an offset.
    fn list(&mut self, query: &str, before: Option<&str>, recording: bool) -> Reply {
        let entries = match self.store() {
            Ok(store) => match store.list() {
                Ok(entries) => entries,
                Err(error) => return Reply::error(error.to_string()),
            },
            Err(reply) if query.is_empty() && before.is_none() => {
                drop(reply);
                Vec::new()
            }
            Err(reply) => return reply,
        };
        let (page, next) = if query.trim().is_empty() {
            let after = before.and_then(parse_cursor);
            let mut rest = entries
                .iter()
                .filter(|e| after.is_none_or(|key| sort_key(e) < key));
            let page: Vec<&Entry> = rest.by_ref().take(PAGE).collect();
            let more = rest.next().is_some();
            let next = page.last().filter(|_| more).map(|e| cursor(e));
            (page, next)
        } else {
            let now = clipboard::now();
            let found = self.ranker.rank_by(&entries, query, usize::MAX, |i| {
                clipboard::boost(&entries[i], now)
            });
            let from: usize = before
                .and_then(|b| b.strip_prefix("at:"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let page: Vec<&Entry> = found
                .iter()
                .skip(from)
                .take(PAGE)
                .map(|&i| &entries[i])
                .collect();
            let next = (from + PAGE < found.len()).then(|| format!("at:{}", from + PAGE));
            (page, next)
        };
        Reply::json(json!({
            "result": "page",
            "entries": page.iter().map(|e| entry_json(e)).collect::<Vec<_>>(),
            "next_before": next,
            "recording": recording,
        }))
    }

    fn content(&mut self, id: Option<i64>) -> Result<(Entry, Vec<u8>), Reply> {
        let id = id.ok_or_else(|| Reply::error("no id"))?;
        match self.store()?.content(id) {
            Ok(Some(found)) => Ok(found),
            Ok(None) => Err(Reply::error("entry no longer in the history")),
            Err(error) => Err(Reply::error(error.to_string())),
        }
    }

    /// An entry's content: text, paths one per line for files, or an image
    /// as PNG.
    fn get(&mut self, id: Option<i64>) -> Reply {
        let (entry, bytes) = match self.content(id) {
            Ok(found) => found,
            Err(reply) => return reply,
        };
        if entry.kind == Kind::Image {
            return match as_png(&bytes) {
                Ok(png) if png.len() <= IMAGE_MAX => png_reply(png),
                Ok(_) => Reply::error("the image is larger than 16 MB"),
                Err(error) => Reply::error(error),
            };
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut text = if entry.kind == Kind::File || entry.mime == "text/uri-list" {
            clipboard::uri_list_paths(&text).join("\n")
        } else {
            text.into_owned()
        };
        if text.len() > TEXT_MAX {
            let mut end = TEXT_MAX;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        Reply::json(json!({"result": "text", "text": text}))
    }

    /// An image entry at most `max_size` px on its longest side, scaled
    /// from its stored thumbnail (or itself, when that is missing).
    fn thumbnail(&mut self, id: Option<i64>, max_size: u32) -> Reply {
        let (entry, bytes) = match self.content(id) {
            Ok(found) => found,
            Err(reply) => return reply,
        };
        if entry.kind != Kind::Image {
            return Reply::error("only images have thumbnails");
        }
        let thumb = self.store.as_ref().map(|s| s.thumbnail(&entry));
        let source = thumb.and_then(|t| std::fs::read(t).ok()).unwrap_or(bytes);
        match scaled_png(&source, max_size) {
            Ok(png) => png_reply(png),
            Err(error) => Reply::error(error),
        }
    }
}

fn png_reply(png: Vec<u8>) -> Reply {
    Reply {
        line: json!({"result": "png", "bytes": png.len()}),
        png,
    }
}

fn entry_json(e: &Entry) -> Value {
    let preview: String = e.preview.chars().take(PREVIEW_MAX).collect();
    let mut entry = json!({
        "id": e.id, "captured_at": e.used_at, "kind": e.kind.as_str(),
        "preview": preview, "pinned": e.pinned, "mime": e.mime,
    });
    if let (Kind::Image, Some(w), Some(h)) = (e.kind, e.width, e.height) {
        entry["width"] = json!(w);
        entry["height"] = json!(h);
    }
    entry
}

/// The order entries are listed in, largest first: pinned, last copied, id.
fn sort_key(e: &Entry) -> (bool, i64, i64) {
    (e.pinned, e.used_at, e.id)
}

fn cursor(e: &Entry) -> String {
    format!("{}:{}:{}", u8::from(e.pinned), e.used_at, e.id)
}

fn parse_cursor(text: &str) -> Option<(bool, i64, i64)> {
    let mut parts = text.split(':');
    let pinned = parts.next()? == "1";
    let used = parts.next()?.parse().ok()?;
    let id = parts.next()?.parse().ok()?;
    Some((pinned, used, id))
}

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// `bytes` as PNG: as they are when they are one, else converted.
fn as_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.starts_with(PNG_MAGIC) {
        return Ok(bytes.to_vec());
    }
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    encode(&image)
}

fn scaled_png(bytes: &[u8], max_size: u32) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    if image.width().max(image.height()) <= max_size {
        return as_png(bytes);
    }
    encode(&image.thumbnail(max_size, max_size))
}

fn encode(image: &image::DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::Limits;

    const NO_LIMITS: Limits = Limits {
        max_entries: 0,
        max_total: 0,
    };

    fn png(w: u32, h: u32) -> Vec<u8> {
        encode(&image::DynamicImage::new_rgb8(w, h)).unwrap()
    }

    /// A store in its own directory with `entries` copied in order, one a
    /// second.
    fn data(name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rn-api-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = Store::open(&dir).unwrap();
        for (i, (mime, bytes)) in entries.iter().enumerate() {
            store
                .insert(mime, bytes, 1000 + i as i64, NO_LIMITS)
                .unwrap();
        }
        dir
    }

    /// Each reply to `requests`: its line, and the PNG after it.
    fn ask(dir: &Path, requests: &[Value]) -> Vec<(Value, Vec<u8>)> {
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        let mut out = Vec::new();
        serve(input.as_bytes(), &mut out, dir, || true).unwrap();
        let mut replies = Vec::new();
        let mut rest = &out[..];
        while !rest.is_empty() {
            let end = rest.iter().position(|&b| b == b'\n').unwrap();
            let line: Value = serde_json::from_slice(&rest[..end]).unwrap();
            let bytes = line["bytes"].as_u64().unwrap_or(0) as usize;
            let png = rest[end + 1..end + 1 + bytes].to_vec();
            rest = &rest[end + 1 + bytes..];
            replies.push((line, png));
        }
        replies
    }

    fn op(op: &str, extra: Value) -> Value {
        let mut request = json!({"version": 1, "op": op});
        if let (Some(r), Some(e)) = (request.as_object_mut(), extra.as_object()) {
            r.extend(e.clone());
        }
        request
    }

    #[test]
    fn a_session_greets_lists_and_gets_text_and_files() {
        let dir = data(
            "text",
            &[
                ("text/plain", b"hello world"),
                ("text/plain", b"https://example.com/page"),
                ("text/uri-list", b"file:///home/me/a%20b.txt\r\n"),
            ],
        );
        let replies = ask(
            &dir,
            &[
                op("hello", json!({})),
                op("list", json!({"query": "", "before": null})),
                op("list", json!({"query": "hello"})),
                json!({"version": 2, "op": "hello"}),
            ],
        );
        assert_eq!(replies[0].0, json!({"result": "hello", "session": true}));
        let page = &replies[1].0;
        assert_eq!(page["recording"], true);
        let kinds: Vec<&str> = page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["file", "link", "text"], "newest first");
        assert_eq!(page["next_before"], Value::Null);
        assert_eq!(replies[2].0["entries"][0]["preview"], "hello world");
        assert_eq!(replies[3].0["result"], "error");

        let ids: Vec<i64> = (page["entries"].as_array().unwrap().iter())
            .map(|e| e["id"].as_i64().unwrap())
            .collect();
        let got = ask(
            &dir,
            &[
                op("get", json!({"id": ids[0]})),
                op("get", json!({"id": ids[2]})),
            ],
        );
        assert_eq!(
            got[0].0,
            json!({"result": "text", "text": "/home/me/a b.txt"})
        );
        assert_eq!(got[1].0, json!({"result": "text", "text": "hello world"}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pages_follow_the_cursor_with_pinned_first() {
        let texts: Vec<String> = (0..120).map(|i| format!("entry {i}")).collect();
        let entries: Vec<(&str, &[u8])> =
            texts.iter().map(|t| ("text/plain", t.as_bytes())).collect();
        let dir = data("pages", &entries);
        let store = Store::open(&dir).unwrap();
        let first = store.list().unwrap().last().unwrap().id;
        store.set_pinned(first, true).unwrap();
        drop(store);
        let mut seen = Vec::new();
        let mut before = Value::Null;
        loop {
            let reply = &ask(&dir, &[op("list", json!({"before": before}))])[0].0;
            for e in reply["entries"].as_array().unwrap() {
                seen.push(e["preview"].as_str().unwrap().to_string());
            }
            before = reply["next_before"].clone();
            if before.is_null() {
                break;
            }
        }
        assert_eq!(seen.len(), 120);
        assert_eq!(seen[0], "entry 0", "pinned first");
        assert_eq!(seen[1], "entry 119");
        assert_eq!(seen[119], "entry 1");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn images_come_as_png_whole_and_scaled() {
        let dir = data(
            "images",
            &[("image/png", &png(2000, 1000)), ("text/plain", b"x")],
        );
        let page = &ask(&dir, &[op("list", json!({}))])[0].0;
        let image = &page["entries"][1];
        assert_eq!(
            (image["width"].as_u64(), image["height"].as_u64()),
            (Some(2000), Some(1000))
        );
        let id = image["id"].clone();
        let text = page["entries"][0]["id"].clone();
        let replies = ask(
            &dir,
            &[
                op("get", json!({"id": id})),
                op("thumbnail", json!({"id": id, "max_size": 480})),
                op("thumbnail", json!({"id": text})),
            ],
        );
        let whole = image::load_from_memory(&replies[0].1).unwrap();
        assert_eq!((whole.width(), whole.height()), (2000, 1000));
        let small = image::load_from_memory(&replies[1].1).unwrap();
        assert_eq!((small.width(), small.height()), (480, 240));
        assert_eq!(replies[2].0["result"], "error");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_history_yet_is_an_empty_page() {
        let dir = std::env::temp_dir().join(format!("rn-api-none-{}", std::process::id()));
        let reply = &ask(&dir, &[op("list", json!({}))])[0].0;
        assert_eq!(reply["entries"], json!([]));
        assert!(!dir.join("clipboard.db").exists(), "nothing written");
    }
}
