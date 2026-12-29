//! Clipboard history: the store, and `rn clip-store`, which `wl-paste
//! --watch` runs on every copy.
//!
//! Metadata lives in SQLite (`$XDG_DATA_HOME/rn/clipboard.db`, WAL, so the
//! daemon reads while `clip-store` writes). Text up to 64 KB is stored
//! inline; images and longer text are files beside it, named by the hash of
//! their content, with a PNG thumbnail (longest side 1024 px) per image.
//! Copying the same content again moves it to the top instead of storing it
//! twice. Past `max_entries` or `max_total`, the entries copied longest ago
//! go first; pinned entries never go and count toward neither limit.

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod history;
mod recording;
pub use recording::Recording;
pub mod preview;

pub(crate) use history::rank_entries;
pub use history::{Edit, History, PendingEdit};

/// Text longer than this is kept in a file rather than in the database.
pub const INLINE_MAX: usize = 64 << 10;
/// Longest side of the thumbnail written beside each image.
pub const THUMB_SIZE: u32 = 1024;
/// Content larger than this is not stored.
pub const CONTENT_MAX: usize = 128 << 20;
const PREVIEW_MAX: usize = 200;
const EXCERPT_MAX: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// A single URL.
    Link,
    /// `text/uri-list` of local files.
    File,
    Image,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Link => "link",
            Kind::File => "file",
            Kind::Image => "image",
        }
    }

    fn parse(text: &str) -> Kind {
        match text {
            "link" => Kind::Link,
            "file" => Kind::File,
            "image" => Kind::Image,
            _ => Kind::Text,
        }
    }
}

/// An entry's metadata: everything but the content.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: i64,
    pub hash: String,
    pub kind: Kind,
    pub mime: String,
    /// One line: the start of the text, the URL, the first path, or
    /// "Image W×H".
    pub preview: String,
    /// The start of the content on one line, for matching.
    pub excerpt: String,
    /// Bytes of content.
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub created_at: i64,
    /// When last copied: the history's order.
    pub used_at: i64,
    pub(crate) copy_order: i64,
    /// Times copied.
    pub uses: u32,
    pub pinned: bool,
}

impl crate::rank::Item for Entry {
    fn name(&self) -> &str {
        &self.preview
    }
    fn haystack(&self) -> &str {
        &self.excerpt
    }
}

/// Limits from the config, applied after every insert.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 0: no limit.
    pub max_entries: usize,
    /// Bytes; 0: no limit.
    pub max_total: u64,
}

impl Limits {
    pub fn from_config(config: &crate::config::Clipboard) -> Self {
        Self {
            max_entries: config.max_entries,
            max_total: config.max_total_bytes(),
        }
    }
}

pub struct Store {
    conn: Connection,
    dir: PathBuf,
    stable_ids: Cell<bool>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS entries (
    id INTEGER PRIMARY KEY,
    hash TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    mime TEXT NOT NULL,
    preview TEXT NOT NULL,
    excerpt TEXT NOT NULL,
    text TEXT,
    size INTEGER NOT NULL,
    width INTEGER,
    height INTEGER,
    created_at INTEGER NOT NULL,
    used_at INTEGER NOT NULL,
    uses INTEGER NOT NULL DEFAULT 1,
    pinned INTEGER NOT NULL DEFAULT 0
);
";

const STABLE_IDS: &str = "
ALTER TABLE entries ADD COLUMN copy_order INTEGER NOT NULL DEFAULT 0;
UPDATE entries SET copy_order = id;
DROP INDEX IF EXISTS entries_order;
CREATE INDEX entries_order ON entries (pinned DESC, used_at DESC, copy_order DESC);
CREATE TABLE clipboard_sequence (last_copy INTEGER NOT NULL);
INSERT INTO clipboard_sequence SELECT COALESCE(MAX(id), 0) FROM entries;
PRAGMA user_version = 1;
";

const COLUMNS: &str = "id, hash, kind, mime, preview, excerpt, size, width, height, created_at, \
                       used_at, uses, pinned";

impl Store {
    /// The store in `dir` (normally `dirs::data()`), created if needed.
    pub fn open(dir: &Path) -> rusqlite::Result<Self> {
        std::fs::create_dir_all(dir.join("clipboard"))
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let mut conn = Connection::open(dir.join("clipboard.db"))?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        if !has_stable_ids(&conn)? {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !has_stable_ids(&tx)? {
                tx.execute_batch(SCHEMA)?;
                tx.execute_batch(STABLE_IDS)?;
            }
            tx.commit()?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS deleted_clipboard (hash TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS clipboard_watcher (id INTEGER PRIMARY KEY, started INTEGER NOT NULL)",
        )?;
        Ok(Self {
            conn,
            dir: dir.to_path_buf(),
            stable_ids: Cell::new(true),
        })
    }

    /// The store in `dir`, read-only: for the daemon's view and the API.
    /// `None` when nothing has been stored yet.
    pub fn open_read_only(dir: &Path) -> Option<Self> {
        let path = dir.join("clipboard.db");
        if !path.exists() {
            return None;
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        conn.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
        let stable_ids = has_stable_ids(&conn).ok()?;
        Some(Self {
            conn,
            dir: dir.to_path_buf(),
            stable_ids: Cell::new(stable_ids),
        })
    }

    /// Read legacy histories before the first write. A long-lived reader
    /// switches to the new order as soon as the writer migrates the database.
    fn order_column(&self) -> rusqlite::Result<&'static str> {
        if !self.stable_ids.get() {
            self.stable_ids.set(has_stable_ids(&self.conn)?);
        }
        Ok(if self.stable_ids.get() {
            "copy_order"
        } else {
            "id"
        })
    }

    fn file(&self, hash: &str) -> PathBuf {
        self.dir.join("clipboard").join(hash)
    }

    /// The thumbnail of an image entry.
    pub fn thumbnail(&self, entry: &Entry) -> PathBuf {
        self.dir
            .join("clipboard")
            .join(format!("{}.thumb.png", entry.hash))
    }

    /// Stores `bytes` copied as `mime` at `now` (Unix seconds), or moves the
    /// same content to the top: its id. `None` when there is nothing worth
    /// keeping (empty or blank text, an image that does not decode).
    pub fn insert(
        &mut self,
        mime: &str,
        bytes: &[u8],
        now: i64,
        limits: Limits,
    ) -> rusqlite::Result<Option<i64>> {
        self.insert_if_current(mime, bytes, now, limits, None)
    }

    fn insert_if_current(
        &mut self,
        mime: &str,
        bytes: &[u8],
        now: i64,
        limits: Limits,
        recording: Option<&Recording>,
    ) -> rusqlite::Result<Option<i64>> {
        let Some(item) = classify(mime, bytes) else {
            if let Some(session) = recording
                && session.fresh(now)
            {
                session.ignored_report(self)?;
            }
            return Ok(None);
        };
        let hash = hash(mime, bytes);
        let file = self.file(&hash);
        let thumb = self.dir.join("clipboard").join(format!("{hash}.thumb.png"));
        // Rendered before taking the writer lock, which pausing waits on.
        let thumbnail = (item.kind == Kind::Image).then(|| render_thumbnail(bytes));
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Pause takes this same writer lock before changing the session.
        if let Some(session) = recording
            && !session
                .current()
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?
        {
            return Ok(None);
        }
        if let Some(session) = recording
            && session.fresh(now)
            && session.initial_report(&tx)?
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM deleted_clipboard WHERE hash = ?1)",
                [&hash],
                |row| row.get::<_, bool>(0),
            )?
        {
            tx.commit()?;
            return Ok(None);
        }
        tx.execute("DELETE FROM deleted_clipboard", [])?;
        let order: i64 = tx.query_row(
            "UPDATE clipboard_sequence SET last_copy = last_copy + 1 RETURNING last_copy",
            [],
            |row| row.get(0),
        )?;
        if let Some(id) = tx
            .query_row("SELECT id FROM entries WHERE hash = ?1", [&hash], |r| {
                r.get::<_, i64>(0)
            })
            .optional()?
        {
            tx.execute(
                "UPDATE entries SET used_at = ?1, uses = uses + 1, copy_order = ?2 WHERE id = ?3",
                params![now, order, id],
            )?;
            tx.commit()?;
            return Ok(Some(id));
        }
        let inline = item.kind != Kind::Image && bytes.len() <= INLINE_MAX;
        if !inline {
            write_atomic(&file, bytes)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        }
        if let Some(Err(error)) = thumbnail
            .map(|png| png.and_then(|png| write_atomic(&thumb, &png).map_err(|e| e.to_string())))
        {
            eprintln!("rn: no thumbnail for a copied image: {error}");
        }
        let text = inline.then(|| String::from_utf8_lossy(bytes).into_owned());
        tx.execute(
            "INSERT INTO entries (hash, kind, mime, preview, excerpt, text, size, width, height,
                                  created_at, used_at, id, copy_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?11)",
            params![
                hash,
                item.kind.as_str(),
                item.mime,
                item.preview,
                item.excerpt,
                text,
                bytes.len() as i64,
                item.size.map(|s| s.0),
                item.size.map(|s| s.1),
                now,
                order,
            ],
        )?;
        tx.commit()?;
        self.evict(limits)?;
        Ok(Some(order))
    }

    /// Every entry, newest first, pinned ones leading.
    pub fn list(&self) -> rusqlite::Result<Vec<Entry>> {
        self.list_page(None, -1)
    }

    pub(crate) fn list_page(
        &self,
        before: Option<(bool, i64, i64)>,
        limit: i64,
    ) -> rusqlite::Result<Vec<Entry>> {
        let order = self.order_column()?;
        let select = format!("SELECT {COLUMNS}, {order} FROM entries");
        let sort = format!("ORDER BY pinned DESC, used_at DESC, {order} DESC");
        if let Some((pinned, time, sequence)) = before {
            let mut statement = self.conn.prepare_cached(&format!(
                "{select} WHERE (pinned, used_at, {order}) < (?1, ?2, ?3) {sort} LIMIT ?4"
            ))?;
            statement
                .query_map(params![pinned, time, sequence, limit], entry_from_row)?
                .collect()
        } else {
            let mut statement = self
                .conn
                .prepare_cached(&format!("{select} {sort} LIMIT ?1"))?;
            statement.query_map([limit], entry_from_row)?.collect()
        }
    }

    pub fn get(&self, id: i64) -> rusqlite::Result<Option<Entry>> {
        let order = self.order_column()?;
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS}, {order} FROM entries WHERE id = ?1"),
                [id],
                entry_from_row,
            )
            .optional()
    }

    /// The scheme and authority of a web link, from the stored excerpt.
    pub fn web_authority(&self, id: i64) -> Option<String> {
        let excerpt: String = self
            .conn
            .query_row(
                "SELECT excerpt FROM entries WHERE id = ?1 AND kind = 'link'",
                [id],
                |row| row.get(0),
            )
            .ok()?;
        let (scheme, rest) = excerpt.split_once("://")?;
        if !matches!(scheme, "http" | "https") {
            return None;
        }
        let end = match rest.find(['/', '?', '#']) {
            Some(end) => scheme.len() + 3 + end,
            // Truncation can stop up to three bytes short of the limit.
            None if excerpt.len() < EXCERPT_MAX - 3 => excerpt.len(),
            None => return None,
        };
        Some(excerpt[..end].into())
    }

    /// The content of entry `id`, as stored.
    pub fn content(&self, id: i64) -> rusqlite::Result<Option<(Entry, Vec<u8>)>> {
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        let text: Option<String> =
            self.conn
                .query_row("SELECT text FROM entries WHERE id = ?1", [id], |r| r.get(0))?;
        let bytes = match text {
            Some(text) => text.into_bytes(),
            None => std::fs::read(self.file(&entry.hash)).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Blob,
                    Box::new(e),
                )
            })?,
        };
        Ok(Some((entry, bytes)))
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE entries SET pinned = ?1 WHERE id = ?2",
            params![pinned, id],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        // Only the most recent copy can still be on the clipboard.
        tx.execute(
            "INSERT OR REPLACE INTO deleted_clipboard (hash)
             SELECT hash FROM entries WHERE id = ?1
             AND copy_order = (SELECT last_copy FROM clipboard_sequence)",
            [id],
        )?;
        let hash: Option<String> = tx
            .query_row(
                "DELETE FROM entries WHERE id = ?1 RETURNING hash",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        tx.commit()?;
        if let Some(hash) = hash {
            self.cleanup(&[hash])?;
        }
        Ok(())
    }

    // Only unlink committed deletions. A concurrent copy may have reclaimed
    // the same hash before we reacquired the SQLite writer lock.
    fn cleanup(&self, hashes: &[String]) -> rusqlite::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        {
            let mut live = tx.prepare("SELECT 1 FROM entries WHERE hash = ?1")?;
            for hash in hashes {
                if !live.exists([hash])? {
                    self.remove_files(hash);
                }
            }
        }
        tx.commit()
    }

    fn remove_files(&self, hash: &str) {
        let _ = std::fs::remove_file(self.file(hash));
        let _ = std::fs::remove_file(self.dir.join("clipboard").join(format!("{hash}.thumb.png")));
    }

    /// Drops the entries copied longest ago until both limits hold.
    pub fn evict(&mut self, limits: Limits) -> rusqlite::Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (count, total): (i64, i64) = tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM entries WHERE pinned = 0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (mut count, mut total) = (count as u64, total as u64);
        let over = |count: u64, total: u64| {
            (limits.max_entries > 0 && count > limits.max_entries as u64)
                || (limits.max_total > 0 && total > limits.max_total)
        };
        if !over(count, total) {
            return Ok(0);
        }
        let mut doomed: Vec<(i64, String)> = Vec::new();
        {
            let mut statement = tx.prepare(
                "SELECT id, hash, size FROM entries WHERE pinned = 0 ORDER BY used_at ASC, copy_order ASC",
            )?;
            let mut rows = statement.query([])?;
            while over(count, total) {
                let Some(row) = rows.next()? else { break };
                doomed.push((row.get(0)?, row.get(1)?));
                count -= 1;
                total = total.saturating_sub(row.get::<_, i64>(2)? as u64);
            }
        }
        for (id, _) in &doomed {
            tx.execute("DELETE FROM entries WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        let hashes: Vec<_> = doomed.into_iter().map(|(_, hash)| hash).collect();
        self.cleanup(&hashes)?;
        Ok(hashes.len())
    }
}

fn has_stable_ids(conn: &Connection) -> rusqlite::Result<bool> {
    conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .map(|version| version >= 1)
}

fn entry_from_row(row: &rusqlite::Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        hash: row.get(1)?,
        kind: Kind::parse(&row.get::<_, String>(2)?),
        mime: row.get(3)?,
        preview: row.get(4)?,
        excerpt: row.get(5)?,
        size: row.get::<_, i64>(6)? as u64,
        width: row.get(7)?,
        height: row.get(8)?,
        created_at: row.get(9)?,
        used_at: row.get(10)?,
        uses: row.get(11)?,
        pinned: row.get(12)?,
        copy_order: row.get(13)?,
    })
}

/// What `classify` makes of a copy.
#[derive(Debug, PartialEq)]
pub struct Classified {
    pub kind: Kind,
    /// The type to store and to copy back as.
    pub mime: String,
    pub preview: String,
    pub excerpt: String,
    pub size: Option<(u32, u32)>,
}

/// Kind, preview and size of `bytes` copied as `mime`; `None` when there is
/// nothing worth keeping.
pub fn classify(mime: &str, bytes: &[u8]) -> Option<Classified> {
    if bytes.is_empty() || bytes.len() > CONTENT_MAX {
        return None;
    }
    if mime.starts_with("image/") {
        let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        return Some(Classified {
            kind: Kind::Image,
            mime: mime.to_string(),
            preview: format!("Image {w}×{h}"),
            excerpt: format!("image {} {w}x{h}", mime.trim_start_matches("image/")),
            size: Some((w, h)),
        });
    }
    let text = String::from_utf8_lossy(bytes);
    if text.trim().is_empty() {
        return None;
    }
    if mime == "text/uri-list" {
        let paths = uri_list_paths(&text);
        let uris = text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .count();
        if !paths.is_empty() && paths.len() == uris {
            let first = crate::dirs::tilde(&paths[0]);
            let preview = match paths.len() {
                1 => one_line(&first, PREVIEW_MAX),
                n => one_line(&format!("{first} and {} more", n - 1), PREVIEW_MAX),
            };
            return Some(Classified {
                kind: Kind::File,
                mime: mime.to_string(),
                excerpt: one_line(&paths.join(" "), EXCERPT_MAX),
                preview,
                size: None,
            });
        }
    }
    let trimmed = text.trim();
    let is_link = !trimmed.contains(char::is_whitespace)
        && ["http://", "https://", "ftp://", "mailto:"]
            .iter()
            .any(|p| trimmed.starts_with(p));
    let first = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    Some(Classified {
        kind: if is_link { Kind::Link } else { Kind::Text },
        mime: "text/plain;charset=utf-8".into(),
        preview: one_line(first, PREVIEW_MAX),
        excerpt: one_line(&text, EXCERPT_MAX),
        size: None,
    })
}

/// `text` on one line, runs of whitespace as one space, at most `max` bytes
/// (on a character boundary).
fn one_line(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max));
    for word in text.split_whitespace() {
        if !out.is_empty() {
            if out.len() + 1 > max {
                break;
            }
            out.push(' ');
        }
        for c in word.chars() {
            if out.len() + c.len_utf8() > max {
                return out;
            }
            out.push(c);
        }
    }
    out
}

/// The local paths in a `text/uri-list`.
/// How much an entry is favoured among close matches: copied lately, often,
/// or pinned. The `c:` view and the API rank with it.
pub fn boost(e: &Entry, now: i64) -> f64 {
    0.5 * crate::rank::decay(now - e.used_at, 3.0)
        + 0.3 * crate::rank::frecency(e.uses.saturating_sub(1), now, now)
        + if e.pinned { 0.2 } else { 0.0 }
}

pub fn uri_list_paths(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(file_uri_path)
        .collect()
}

/// How long ago, short, for the list: "now", "5m", "3h", "2d", "4w", "1y".
pub fn age_short(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        86_400..604_800 => format!("{}d", secs / 86_400),
        604_800..31_536_000 => format!("{}w", secs / 604_800),
        _ => format!("{}y", secs / 31_536_000),
    }
}

/// How long ago, in words, for the details: "just now", "5 minutes ago".
pub fn age_long(secs: i64) -> String {
    let secs = secs.max(0);
    let (n, unit) = match secs {
        0..60 => return "just now".into(),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        86_400..604_800 => (secs / 86_400, "day"),
        604_800..31_536_000 => (secs / 604_800, "week"),
        _ => (secs / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// "512 B", "1.5 KB", "12.0 MB".
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

/// The path of a `file://` URI, percent-decoded.
fn file_uri_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            let byte = hi << 4 | lo;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Which of the offered types to store: an image only when no plain text is
/// offered (office suites offer a picture of the text too), then a file
/// list, then plain text. `None` for password managers' offers.
pub fn choose_mime(types: &[String]) -> Option<&str> {
    if types.iter().any(|t| t == "x-kde-passwordManagerHint") {
        return None;
    }
    let find = |want: &str| types.iter().find(|t| *t == want).map(String::as_str);
    let has_text = types
        .iter()
        .any(|t| t.starts_with("text/plain") || t == "UTF8_STRING");
    if !has_text {
        for image in [
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "image/bmp",
        ] {
            if let Some(t) = find(image) {
                return Some(t);
            }
        }
    }
    [
        "text/uri-list",
        "text/plain;charset=utf-8",
        "text/plain",
        "UTF8_STRING",
        "STRING",
        "TEXT",
    ]
    .into_iter()
    .find_map(find)
}

/// A hex digest of the type and content: FNV-1a, 128 bits. Not for
/// security; only to find the same copy again, and stable across builds.
pub fn hash(mime: &str, bytes: &[u8]) -> String {
    const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013B;
    let mut h = OFFSET;
    let kind = if mime.starts_with("image/") {
        mime
    } else {
        "text"
    };
    for &b in kind.as_bytes().iter().chain([0u8].iter()).chain(bytes) {
        h ^= b as u128;
        h = h.wrapping_mul(PRIME);
    }
    format!("{h:032x}")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn render_thumbnail(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let image = if image.width().max(image.height()) > THUMB_SIZE {
        image.thumbnail(THUMB_SIZE, THUMB_SIZE)
    } else {
        image
    };
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `rn clip-store`: run by `wl-paste --watch` on every copy. The content
/// wl-paste chose arrives on stdin and is read and dropped; the type to keep
/// is chosen from the offer and fetched again. True when something was
/// recorded.
pub fn store_from_wl_paste() -> Result<bool, String> {
    // Drained first on every path: wl-paste must not hit a closed pipe.
    let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
    let Some(recording) = Recording::callback().map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    let ignored = || {
        if !recording.fresh(now()) {
            return Ok(false);
        }
        let mut store = Store::open(&crate::dirs::data()).map_err(|e| e.to_string())?;
        recording
            .ignored_report(&mut store)
            .map_err(|e| e.to_string())?;
        Ok(false)
    };
    match std::env::var("CLIPBOARD_STATE").as_deref() {
        Ok("sensitive") | Ok("nil") | Ok("clear") => return ignored(),
        _ => {}
    }
    let types = wl_paste(&["--list-types"])?;
    let types: Vec<String> = String::from_utf8_lossy(&types)
        .lines()
        .map(str::to_string)
        .collect();
    let Some(mime) = choose_mime(&types) else {
        return ignored();
    };
    let bytes = wl_paste(&["--no-newline", "--type", mime])?;
    let config = crate::config::load();
    let mut store = Store::open(&crate::dirs::data()).map_err(|e| e.to_string())?;
    store
        .insert_if_current(
            mime,
            &bytes,
            now(),
            Limits::from_config(&config.clipboard),
            Some(&recording),
        )
        .map(|id| id.is_some())
        .map_err(|e| e.to_string())
}

fn wl_paste(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("wl-paste")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run wl-paste: {e}"))?;
    Ok(out.stdout)
}

/// Puts `bytes` on the clipboard as `mime` with `wl-copy`, which stays in
/// the background to serve it. The watcher then sees the copy and moves the
/// entry to the top of the history.
pub fn copy(mime: &str, bytes: &[u8]) -> Result<(), String> {
    copy_with(Path::new("wl-copy"), mime, bytes)
}

fn copy_with(program: &Path, mime: &str, bytes: &[u8]) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run wl-copy: {e}"))?;
    // A stalled reader can fill the pipe before we even reach wait(), and
    // anything that inherited its read end can keep it open after a kill.
    // Feed it without blocking, from this thread, so a timeout always
    // returns; the child is reaped on every path.
    let stdin = child.stdin.take().expect("piped stdin");
    let fd = std::os::fd::AsRawFd::as_raw_fd(&stdin);
    // SAFETY: stdin owns the descriptor while fcntl runs.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        // A blocking pipe could outlast the timeout, so do not feed one.
        let error = std::io::Error::last_os_error();
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("cannot prepare wl-copy's input: {error}"));
    }
    let mut stdin = Some(stdin);
    let (mut written, mut write_error) = (0, None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let status = loop {
        if let Some(pipe) = stdin.as_mut() {
            match pipe.write(&bytes[written..]) {
                Ok(n) => written += n,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    wait_writable(fd, deadline)
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => write_error = Some(error),
            }
            if written == bytes.len() || write_error.is_some() {
                // Closing it is the end of input wl-copy waits for.
                stdin = None;
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {}
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(error) => format!("cannot wait for wl-copy: {error}"),
                    _ => "wl-copy timed out".into(),
                });
            }
        }
    };
    if !status.success() {
        return Err(format!("wl-copy exited with {status}"));
    }
    match write_error {
        Some(error) => Err(format!("cannot write to wl-copy: {error}")),
        None if written < bytes.len() => Err("wl-copy exited before reading the copy".into()),
        None => Ok(()),
    }
}

/// Waits until the pipe `fd` takes more, its reader is gone, or `deadline`;
/// at most 50 ms, so the caller still sees the child exit while another
/// process keeps the pipe full.
fn wait_writable(fd: std::os::fd::RawFd, deadline: std::time::Instant) {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    let timeout = left.min(std::time::Duration::from_millis(50)).as_millis() as i32;
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid pollfd for the length given. An error, such as
    // EINTR, only means the caller tries the write again sooner.
    unsafe { libc::poll(&mut poll, 1, timeout) };
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) const NO_LIMITS: Limits = Limits {
        max_entries: 0,
        max_total: 0,
    };

    pub(super) fn store(name: &str) -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rn-clip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Store::open(&dir).unwrap(), dir)
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30]));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn previews(store: &Store) -> Vec<String> {
        store
            .list()
            .unwrap()
            .into_iter()
            .map(|e| e.preview)
            .collect()
    }

    #[test]
    fn copies_are_listed_newest_first_and_repeats_move_up() {
        let (mut s, dir) = store("order");
        let one = s.insert("text/plain", b"one", 1, NO_LIMITS).unwrap();
        let two = s.insert("text/plain", b"two", 2, NO_LIMITS).unwrap();
        assert_eq!(s.insert("UTF8_STRING", b"one", 3, NO_LIMITS).unwrap(), one);
        assert_eq!(previews(&s), ["one", "two"]);
        assert_eq!(s.list().unwrap()[0].uses, 2);
        // Within the same second as well.
        assert_eq!(s.insert("text/plain", b"two", 3, NO_LIMITS).unwrap(), two);
        assert_eq!(previews(&s), ["two", "one"]);
        assert_eq!(
            s.insert("text/plain", b"  \n ", 4, NO_LIMITS).unwrap(),
            None
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_history_snapshot_searches_and_edits_entries_without_a_window() {
        let (mut writer, dir) = store("history-snapshot");
        let old = writer
            .insert("text/plain", "one\nŽiveli".as_bytes(), 1, NO_LIMITS)
            .unwrap()
            .unwrap();
        let latest = writer
            .insert("text/plain", b"two", 2, NO_LIMITS)
            .unwrap()
            .unwrap();
        let mut history = History::open(&dir);
        let mut ranker = crate::rank::Ranker::default();
        assert_eq!(history.count(), 2);
        assert_eq!(
            history.search(&mut ranker, "", 1, 3).next().unwrap().id,
            latest
        );
        let result = history.search(&mut ranker, "živeli", 1, 3).next().unwrap();
        assert_eq!(result.id, old);
        let content = preview::read(&dir, result).unwrap();
        assert!(matches!(content.body, preview::Body::Text(text) if text == "one\nŽiveli"));
        assert!(content.details.contains(&("Lines", "2".into())));

        assert!(content.details.contains(&("Times copied", "1".into())));
        assert!(content.details.contains(&("First copied", "N/A".into())));

        let ids = |history: &History| -> Vec<i64> {
            let mut ranker = crate::rank::Ranker::default();
            let found = history.search(&mut ranker, "", 9, 3);
            found.map(|entry| entry.id).collect()
        };
        // Every edit shows at once, and the same once stored; storing it
        // twice changes nothing.
        let entry = history.entry(old).unwrap().clone();
        for (edit, expected) in [
            (Edit::TogglePin, vec![old, latest]),
            (Edit::TogglePin, vec![latest, old]),
            (Edit::Delete, vec![latest]),
        ] {
            let write = history.edit(old, edit).unwrap();
            assert_eq!(ids(&history), expected);
            write.run().unwrap();
            write.run().unwrap();
            assert_eq!(ids(&History::open(&dir)), expected);
        }
        assert!(history.edit(old, Edit::Delete).is_none());
        assert!(preview::read(&dir, &entry).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_entries_keep_their_ids_and_deleted_ids_are_not_reused() {
        let dir = std::env::temp_dir().join(format!("rn-clip-legacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Connection::open(dir.join("clipboard.db")).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute(
            "INSERT INTO entries (id, hash, kind, mime, preview, excerpt, text, size, created_at,
                                  used_at)
             VALUES (42, ?1, 'text', 'text/plain', 'old', 'old', 'old', 3, 10, 10)",
            [hash("text/plain", b"old")],
        )
        .unwrap();
        drop(db);
        let reader = Store::open_read_only(&dir).unwrap();
        assert_eq!(reader.list().unwrap()[0].id, 42);

        let mut writer = Store::open(&dir).unwrap();
        assert_eq!(
            writer.insert("text/plain", b"old", 10, NO_LIMITS).unwrap(),
            Some(42)
        );
        assert_eq!(reader.get(42).unwrap().unwrap().copy_order, 43);
        assert_eq!(reader.content(42).unwrap().unwrap().1, b"old");
        writer.delete(42).unwrap();
        assert_eq!(
            writer.insert("text/plain", b"new", 10, NO_LIMITS).unwrap(),
            Some(44)
        );
        assert!(reader.get(42).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn kinds_and_previews() {
        let c = |mime: &str, text: &str| classify(mime, text.as_bytes()).unwrap();
        assert_eq!(c("text/plain", "https://example.com/a?b").kind, Kind::Link);
        let text = c("text/plain", "\n\n  first   line \nsecond");
        assert_eq!(
            (text.kind, text.preview.as_str()),
            (Kind::Text, "first line")
        );
        assert_eq!(text.excerpt, "first line second");
        let files = c(
            "text/uri-list",
            "file:///tmp/a%20b.txt\r\nfile:///tmp/c\r\n",
        );
        assert_eq!(
            (files.kind, files.preview.as_str()),
            (Kind::File, "/tmp/a b.txt and 1 more")
        );
        assert_eq!(c("text/uri-list", "https://x.org/\n").kind, Kind::Link);
        let image = classify("image/png", &png(30, 20)).unwrap();
        assert_eq!(
            (image.kind, image.preview.as_str()),
            (Kind::Image, "Image 30×20")
        );
        assert_eq!(classify("image/png", b"not a picture"), None);
    }

    #[test]
    fn long_text_and_images_are_files_and_come_back_whole() {
        let (mut s, dir) = store("files");
        let long = "x".repeat(INLINE_MAX + 1);
        let id = s
            .insert("text/plain", long.as_bytes(), 1, NO_LIMITS)
            .unwrap()
            .unwrap();
        assert_eq!(s.content(id).unwrap().unwrap().1, long.as_bytes());
        let picture = png(2000, 500);
        let id = s
            .insert("image/png", &picture, 2, NO_LIMITS)
            .unwrap()
            .unwrap();
        let (entry, bytes) = s.content(id).unwrap().unwrap();
        assert_eq!(bytes, picture);
        assert_eq!((entry.width, entry.height), (Some(2000), Some(500)));
        let thumb = image::open(s.thumbnail(&entry)).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (1024, 256));
        s.delete(id).unwrap();
        assert!(!s.thumbnail(&entry).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn eviction_drops_the_oldest_and_spares_pinned_entries() {
        let (mut s, dir) = store("evict");
        let id = s
            .insert("text/plain", b"keep me", 1, NO_LIMITS)
            .unwrap()
            .unwrap();
        s.set_pinned(id, true).unwrap();
        let limits = Limits {
            max_entries: 2,
            max_total: 0,
        };
        for (i, text) in ["a", "b", "c", "d"].iter().enumerate() {
            s.insert("text/plain", text.as_bytes(), 10 + i as i64, limits)
                .unwrap();
        }
        assert_eq!(previews(&s), ["keep me", "d", "c"]);
        // 1000 + 1 + 1 bytes is one over: the oldest, "c", goes.
        let limits = Limits {
            max_entries: 0,
            max_total: 1001,
        };
        s.insert("text/plain", "e".repeat(1000).as_bytes(), 20, limits)
            .unwrap();
        let left = previews(&s);
        assert_eq!(left.len(), 3, "{left:?}");
        assert_eq!((left[0].as_str(), left[2].as_str()), ("keep me", "d"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn password_offers_are_skipped_and_text_beats_pictures_of_it() {
        let t = |types: &[&str]| types.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert_eq!(
            choose_mime(&t(&["text/plain", "x-kde-passwordManagerHint"])),
            None
        );
        assert_eq!(
            choose_mime(&t(&["image/png", "text/plain"])),
            Some("text/plain")
        );
        assert_eq!(
            choose_mime(&t(&["text/html", "image/png"])),
            Some("image/png")
        );
        assert_eq!(
            choose_mime(&t(&[
                "text/plain",
                "text/uri-list",
                "x-special/gnome-copied-files"
            ])),
            Some("text/uri-list")
        );
        assert_eq!(choose_mime(&t(&["application/x-foo"])), None);
    }

    #[test]
    fn a_large_copy_is_not_slowed_by_a_full_pipe() {
        let dir = std::env::temp_dir().join(format!("rn-copy-large-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let helper = dir.join("wl-copy");
        crate::testing::write_script(&helper, "#!/bin/sh\nexec cat > /dev/null\n");
        let started = std::time::Instant::now();
        assert_eq!(
            copy_with(&helper, "text/plain", &vec![b'x'; 64 << 20]),
            Ok(())
        );
        // A sleep per full pipe made this take seconds on one CPU.
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_times_out_while_another_process_holds_the_pipe() {
        let dir = std::env::temp_dir().join(format!("rn-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let helper = dir.join("wl-copy");
        // The background sleep keeps the pipe open after the helper is killed.
        crate::testing::write_script(&helper, "#!/bin/sh\nsleep 6 <&0 &\nexec sleep 6\n");
        let started = std::time::Instant::now();
        let result = copy_with(&helper, "text/plain", &vec![b'x'; 1 << 20]);
        assert_eq!(result, Err("wl-copy timed out".into()));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_delete_and_delayed_cleanup_preserve_live_payloads() {
        let (mut store, dir) = store("cleanup");
        let bytes = vec![b'x'; INLINE_MAX + 1];
        let id = store
            .insert("text/plain", &bytes, 1, NO_LIMITS)
            .unwrap()
            .unwrap();
        let reader = Store::open_read_only(&dir).unwrap();
        assert!(reader.delete(id).is_err());
        assert_eq!(reader.content(id).unwrap().unwrap().1, bytes);
        let hash = reader.get(id).unwrap().unwrap().hash;
        store.delete(id).unwrap();
        let next = store
            .insert("text/plain", &bytes, 2, NO_LIMITS)
            .unwrap()
            .unwrap();
        store.cleanup(std::slice::from_ref(&hash)).unwrap();
        assert_eq!(reader.content(next).unwrap().unwrap().1, bytes);
        std::fs::remove_file(store.file(&hash)).unwrap();
        assert!(reader.content(next).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_only_store_reads_and_refuses_writes() {
        let (mut s, dir) = store("ro");
        s.insert("text/plain", b"hello", 1, NO_LIMITS).unwrap();
        let ro = Store::open_read_only(&dir).unwrap();
        assert_eq!(previews(&ro), ["hello"]);
        assert!(ro.set_pinned(1, true).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ages_and_sizes_read_well() {
        assert_eq!(age_short(5), "now");
        assert_eq!(age_short(300), "5m");
        assert_eq!(age_short(7200), "2h");
        assert_eq!(age_short(3 * 86_400), "3d");
        assert_eq!(age_long(60), "1 minute ago");
        assert_eq!(age_long(7200), "2 hours ago");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(12 << 20), "12.0 MB");
    }

    #[test]
    fn one_line_keeps_character_boundaries() {
        assert_eq!(one_line("  a \n\t b  ", 10), "a b");
        assert_eq!(one_line("ééé", 5), "éé");
        assert_eq!(one_line("abc def", 5), "abc d");
    }
}
