//! What the files view shows of the selected file: a picture, the start of
//! a text, or its type's icon, above its details. Read on a worker thread.

use gtk4::gio;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use rn::clipboard::human_size;
use rn::clipboard::preview::{Body, Content};
use std::fs::{File, Metadata};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::Mutex;
use std::time::SystemTime;

/// Read of a file for its type and its text.
const HEAD: u64 = 16 << 10;
/// The longer side of a picture shown, as the clipboard's thumbnails.
const PICTURE_SIZE: u32 = 1024;
/// Pictures that take more memory than this to decode show an icon.
const PICTURE_MEMORY: u64 = 256 << 20;
/// Pictures that take more than this are decoded one at a time, as two are
/// read at once (`LOADS`): their memory does not add up.
const LARGE_PICTURE: u64 = 64 << 20;
static LARGE_PICTURES: Mutex<()> = Mutex::new(());
const FOLDER: &str = "inode/directory";
/// The detail of a folder that is counted after it is shown.
pub const FOLDER_SIZE: &str = "Size on disk";

/// The preview of `path`; `None` when it is gone.
pub fn read(path: &Path) -> Option<Content> {
    // What a link leads to; the link itself when that is missing.
    let meta = std::fs::metadata(path)
        .or_else(|_| std::fs::symlink_metadata(path))
        .ok()?;
    // Only regular files are opened: a pipe would block, a device has no end.
    let head = if meta.is_file() {
        head(path).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mime = mime(path, &meta, &head);
    let mut size = None;
    let body = if let Some((image, dimensions)) =
        mime.starts_with("image/").then(|| picture(path)).flatten()
    {
        size = Some(dimensions);
        Body::Image(Some(image))
    } else if let Some(text) = text(&head) {
        Body::Text(if meta.len() > HEAD {
            format!("{text}\n…")
        } else {
            text.into()
        })
    } else {
        Body::Icon(mime.clone())
    };

    let name = path.file_name().unwrap_or(path.as_os_str());
    let mut details = vec![
        ("Name", name.to_string_lossy().into_owned()),
        ("Path", rn::dirs::tilde(&path.to_string_lossy())),
        ("Type", mime),
    ];
    if let Some((width, height)) = size {
        details.push(("Dimensions", format!("{width} × {height}")));
    }
    if meta.is_file() {
        details.push(("Size", human_size(meta.len())));
    } else if meta.is_dir() {
        details.push((FOLDER_SIZE, "Calculating…".into()));
    }
    if let Ok(modified) = meta.modified() {
        details.push(("Last modified", date(modified)));
    }
    Some(Content {
        body,
        details,
        columns: 1,
        rows: 6,
    })
}

fn head(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    File::open(path)?.take(HEAD).read_to_end(&mut head)?;
    Ok(head)
}

/// The type by name and, where that says little, by content.
fn mime(path: &Path, meta: &Metadata, head: &[u8]) -> String {
    if meta.is_dir() {
        return FOLDER.into();
    }
    if meta.is_symlink() {
        return "inode/symlink".into();
    }
    if !meta.is_file() {
        return "inode/special".into();
    }
    let (content_type, _) = gio::content_type_guess(Some(path), Some(head));
    gio::content_type_get_mime_type(&content_type)
        .unwrap_or(content_type)
        .into()
}

/// `head` as text: UTF-8 up to a character the limit cut, no NUL.
fn text(head: &[u8]) -> Option<&str> {
    let text = match std::str::from_utf8(head) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&head[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    (!text.trim().is_empty() && !text.contains('\0')).then_some(text)
}

/// The picture upright, no larger than shown, and its own dimensions.
fn picture(path: &Path) -> Option<(RgbaImage, (u32, u32))> {
    let file = BufReader::new(File::open(path).ok()?);
    let mut reader = ImageReader::new(file).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(PICTURE_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    if decoder.total_bytes() > PICTURE_MEMORY {
        return None;
    }
    // Held until it is scaled down. A decoder that panicked leaves nothing
    // behind that the next would trip over.
    let _alone = (decoder.total_bytes() > LARGE_PICTURE)
        .then(|| LARGE_PICTURES.lock().unwrap_or_else(|e| e.into_inner()));
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    let dimensions = (image.width(), image.height());
    if dimensions.0.max(dimensions.1) > PICTURE_SIZE {
        image = image.thumbnail(PICTURE_SIZE, PICTURE_SIZE);
    }
    Some((image.into_rgba8(), dimensions))
}

fn date(time: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%a %d %b %Y, %H:%M")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail<'a>(content: &'a Content, key: &str) -> Option<&'a str> {
        let mut details = content.details.iter();
        details.find(|(k, _)| *k == key).map(|(_, v)| v.as_str())
    }

    #[test]
    fn files_show_as_a_picture_text_or_icon_with_details() {
        let dir = std::env::temp_dir().join(format!("rn-file-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let folder = read(&dir).unwrap();
        assert!(matches!(&folder.body, Body::Icon(mime) if mime == FOLDER));
        assert_eq!(detail(&folder, "Type"), Some(FOLDER));
        assert!(detail(&folder, FOLDER_SIZE).is_some());

        let png = dir.join("wide.png");
        RgbaImage::new(2048, 512).save(&png).unwrap();
        let content = read(&png).unwrap();
        assert!(
            matches!(&content.body, Body::Image(Some(i)) if i.dimensions() == (1024, 256)),
            "shown no larger than needed"
        );
        assert_eq!(detail(&content, "Dimensions"), Some("2048 × 512"));

        // Cut in the middle of a character.
        let note = dir.join("note.txt");
        std::fs::write(&note, format!("x{}", "č".repeat(HEAD as usize))).unwrap();
        let content = read(&note).unwrap();
        assert!(
            matches!(&content.body, Body::Text(t) if t.starts_with("xč") && t.ends_with("č\n…"))
        );
        assert_eq!(detail(&content, "Size"), Some("32.0 KB"));

        for (name, bytes) in [
            ("broken.png", &b"\x89PNG\r\n\x1a\n\0\0"[..]),
            ("data.bin", b"\0\x01\x02"),
            ("empty.txt", b""),
        ] {
            std::fs::write(dir.join(name), bytes).unwrap();
            let content = read(&dir.join(name)).unwrap();
            assert!(matches!(content.body, Body::Icon(_)), "{name}");
        }

        let link = dir.join("link");
        std::os::unix::fs::symlink(dir.join("nowhere"), &link).unwrap();
        assert_eq!(detail(&read(&link).unwrap(), "Type"), Some("inode/symlink"));
        // Opening a pipe without a writer would never return.
        let pipe = std::ffi::CString::new(dir.join("pipe").to_str().unwrap()).unwrap();
        // SAFETY: a valid C string.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert!(matches!(
            read(&dir.join("pipe")).unwrap().body,
            Body::Icon(_)
        ));
        assert!(read(&dir.join("gone")).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
