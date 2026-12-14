//! Background cache lookups and bounded downloads for the newest viewport.

use async_channel::{Receiver, Sender};
use gtk4::glib;
use image::{ImageReader, RgbaImage};
use rn::{clipboard::Store, dirs};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const SIZE: u32 = 32;
const PIXEL_BYTES: usize = (SIZE * SIZE * 4) as usize;
const DOWNLOAD_LIMIT: usize = 128 << 10;
const MAX_DOWNLOADS: usize = 3;
const MEMORY_LIMIT: usize = 128;
const DISK_LIMIT: usize = 512;
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

type Pixels = Arc<[u8]>;
pub type Found = (i64, Pixels);

enum Event {
    ViewportChanged,
    Downloaded(String, Option<Pixels>),
    Stop,
}

pub struct Favicons {
    viewport: Sender<Vec<i64>>,
    events: mpsc::Sender<Event>,
}

impl Favicons {
    pub fn start() -> std::io::Result<(Self, Receiver<Found>)> {
        let (viewport, pending) = async_channel::bounded(1);
        let (ready, found) = async_channel::bounded(1);
        let (events, receive) = mpsc::channel();
        let downloads = events.clone();
        std::thread::Builder::new()
            .name("rn-favicons".into())
            .spawn(move || run(pending, ready, receive, downloads))?;
        Ok((Self { viewport, events }, found))
    }

    pub fn request(&self, visible: Vec<i64>) {
        // A queued viewport change already wakes the worker.
        if matches!(self.viewport.force_send(visible), Ok(None)) {
            let _ = self.events.send(Event::ViewportChanged);
        }
    }
}

impl Drop for Favicons {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
    }
}

fn run(
    pending: Receiver<Vec<i64>>,
    ready: Sender<Found>,
    events: mpsc::Receiver<Event>,
    downloads: mpsc::Sender<Event>,
) {
    let mut cache = Cache::new(dirs::cache().join("favicons"));
    let data = dirs::data();
    let mut visible = Vec::new();
    let mut store = None;
    let mut in_flight = HashSet::new();
    while let Ok(event) = events.recv() {
        let downloaded = match event {
            Event::Stop => break,
            Event::ViewportChanged => None,
            Event::Downloaded(host, icon) => {
                in_flight.remove(&host);
                cache.remember(&host, icon.clone());
                icon.map(|icon| (host, icon))
            }
        };
        if let Ok(ids) = pending.try_recv() {
            if !ids.is_empty() && store.is_none() {
                store = Store::open_read_only(&data);
            }
            visible = ids
                .into_iter()
                .filter_map(|id| {
                    let authority = store.as_ref()?.web_authority(id)?;
                    Some((id, hostname(&authority)?))
                })
                .collect();
        }
        visible.retain(|(id, host)| {
            if in_flight.contains(host) {
                return true;
            }
            if let Some(cached) = cache.lookup(host) {
                if let Some(icon) = cached {
                    let _ = ready.send_blocking((*id, icon));
                }
                return false;
            }
            if in_flight.len() < MAX_DOWNLOADS {
                let requested = host.clone();
                let downloads = downloads.clone();
                if std::thread::Builder::new()
                    .name("rn-favicon-fetch".into())
                    .spawn(move || {
                        let icon = fetch(&requested).map(Pixels::from);
                        let _ = downloads.send(Event::Downloaded(requested, icon));
                    })
                    .is_ok()
                {
                    in_flight.insert(host.clone());
                } else {
                    cache.remember(host, None);
                    return false;
                }
            }
            true
        });
        if let Some((host, icon)) = downloaded {
            cache.save(&cache.dir.join(host), &icon);
        }
    }
}

fn hostname(authority: &str) -> Option<String> {
    let uri = glib::Uri::parse(authority, glib::UriFlags::NONE).ok()?;
    if !matches!(uri.scheme().as_str(), "http" | "https") || uri.userinfo().is_some() {
        return None;
    }
    let host = uri.host()?.trim_end_matches('.').to_ascii_lowercase();
    let (_, suffix) = host.rsplit_once('.')?;
    // Only DNS hostnames, with characters safe in the cache filename and
    // the provider's query string. Keep local names and IPs local.
    if host.len() > 253
        || matches!(
            suffix,
            "local"
                | "localhost"
                | "internal"
                | "lan"
                | "test"
                | "invalid"
                | "example"
                | "onion"
                | "arpa"
        )
        || !suffix.bytes().any(|b| b.is_ascii_alphabetic())
        || !host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some(host)
}

struct Cache {
    dir: PathBuf,
    entries: HashMap<String, (Instant, Option<Pixels>)>,
    writes: usize,
}

impl Cache {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            entries: HashMap::new(),
            writes: 0,
        }
    }

    /// A cached failure suppresses retries, while a miss can start a download.
    fn lookup(&mut self, host: &str) -> Option<Option<Pixels>> {
        let now = Instant::now();
        if let Some((seen, pixels)) = self.entries.get_mut(host)
            && (pixels.is_some() || now.duration_since(*seen) < RETRY_AFTER)
        {
            if pixels.is_some() {
                *seen = now;
            }
            return Some(pixels.clone());
        }
        let path = self.dir.join(host);
        let bytes = read_bounded(&path, PIXEL_BYTES).filter(|bytes| bytes.len() == PIXEL_BYTES)?;
        let pixels = Some(Pixels::from(bytes));
        self.remember(host, pixels.clone());
        Some(pixels)
    }

    fn remember(&mut self, host: &str, pixels: Option<Pixels>) {
        if self.entries.len() >= MEMORY_LIMIT
            && let Some(oldest) = self.entries.iter().min_by_key(|(_, (time, _))| *time)
        {
            let oldest = oldest.0.clone();
            self.entries.remove(&oldest);
        }
        self.entries.insert(host.into(), (Instant::now(), pixels));
    }

    fn save(&mut self, path: &Path, bytes: &[u8]) {
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let tmp = self.dir.join(format!(".{}.tmp", std::process::id()));
        if fs::write(&tmp, bytes)
            .and_then(|()| fs::rename(&tmp, path))
            .is_err()
        {
            let _ = fs::remove_file(&tmp);
            return;
        }
        // Bound the cache without scanning it for every icon.
        if self.writes.is_multiple_of(32)
            && let Ok(files) = fs::read_dir(&self.dir)
        {
            let mut files: Vec<_> = files
                .flatten()
                .filter_map(|file| {
                    let metadata = file.metadata().ok()?;
                    (metadata.is_file() && metadata.len() == PIXEL_BYTES as u64)
                        .then(|| (metadata.modified().ok(), file.path()))
                })
                .collect();
            let excess = files.len().saturating_sub(DISK_LIMIT);
            if excess > 0 {
                files.sort_unstable();
                for (_, path) in files.into_iter().take(excess) {
                    let _ = fs::remove_file(path);
                }
            }
        }
        self.writes += 1;
    }
}

fn read_bounded(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn fetch(host: &str) -> Option<Vec<u8>> {
    let url = format!("https://www.google.com/s2/favicons?domain={host}&sz={SIZE}");
    let mut child = Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--location",
            "--max-redirs",
            "2",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "3",
            "--max-filesize",
            &DOWNLOAD_LIMIT.to_string(),
            &url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child.stdout.take().is_some_and(|out| {
        out.take((DOWNLOAD_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() <= DOWNLOAD_LIMIT
    });
    if !read {
        let _ = child.kill();
    }
    if !child.wait().ok()?.success() || !read {
        return None;
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    limits.max_alloc = Some(8 << 20);
    reader.limits(limits);
    let icon = reader.decode().ok()?.thumbnail(SIZE, SIZE).into_rgba8();
    let mut canvas = RgbaImage::new(SIZE, SIZE);
    image::imageops::replace(
        &mut canvas,
        &icon,
        ((SIZE - icon.width()) / 2).into(),
        ((SIZE - icon.height()) / 2).into(),
    );
    Some(canvas.into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favicon_requests_use_only_the_normalized_web_hostname() {
        assert_eq!(
            hostname("https://EXAMPLE.ORG.:8443").as_deref(),
            Some("example.org")
        );
        for address in [
            "ftp://example.org",
            "https://username:password@example.org",
            "http://127.0.0.1",
            "http://[::1]",
            "http://service.corp.local",
            "http://router",
            "https://evil&another=value.com",
        ] {
            assert!(hostname(address).is_none(), "{address}");
        }
    }

    #[test]
    fn favicon_decode_limits_dimensions_and_produces_a_fixed_size() {
        use image::{DynamicImage, ImageFormat};

        let encode = |image: RgbaImage| {
            let mut out = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(image)
                .write_to(&mut out, ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let normal = RgbaImage::from_pixel(48, 24, image::Rgba([255, 0, 0, 255]));
        let pixels = decode(&encode(normal)).unwrap();
        let icon = RgbaImage::from_raw(SIZE, SIZE, pixels).unwrap();
        assert_eq!(icon.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(icon.get_pixel(16, 16).0, [255, 0, 0, 255]);
        assert!(decode(&encode(RgbaImage::new(257, 1))).is_none());
    }
}
