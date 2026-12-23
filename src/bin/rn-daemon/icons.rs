//! Theme icons for the window, found by `rn::icons` rather than by GTK,
//! which would index every icon of the theme. GTK draws them, and gets a
//! theme of its own with just the icons its widgets use.

use gtk4::{self as gtk, gdk, gio, prelude::*};
use rn::icons::Themes;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Loaded icons kept at most, as GTK keeps the last 100 it looked up.
const KEPT: usize = 100;
/// GTK's size for icons without a pixel size: `-gtk-icon-size`.
const DEFAULT_SIZE: i32 = 16;
/// GTK's theme: links to the chosen theme's files for GTK's own widgets.
const GTK_THEME: &str = "rn-gtk";
/// The icons GTK's widgets and style sheet ask for by name.
const GTK_ICONS: [&str; 16] = [
    "image-missing",
    "object-select-symbolic",
    "pan-down-symbolic",
    "pan-up-symbolic",
    "pan-start-symbolic",
    "pan-end-symbolic",
    "pan-end-symbolic-rtl",
    "go-previous-symbolic",
    "go-next-symbolic",
    "open-menu-symbolic",
    "process-working-symbolic",
    "window-close-symbolic",
    "edit-clear-symbolic",
    "edit-find-symbolic",
    "list-add-symbolic",
    "list-remove-symbolic",
];
const GTK_INDEX: &str = "[Icon Theme]\nName=rn-gtk\nInherits=hicolor\nDirectories=icons\n\n\
                         [icons]\nSize=16\nMinSize=1\nMaxSize=512\nType=Scalable\n";

#[derive(Default)]
struct Icons {
    themes: Option<Themes>,
    found: HashMap<(String, i32, i32), Option<PathBuf>>,
    loaded: HashMap<(PathBuf, i32, i32), gtk::IconPaintable>,
}

thread_local! {
    static ICONS: RefCell<Icons> = RefCell::default();
}

/// Shows `theme` and what it inherits from now on.
pub fn set_theme(theme: &str) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let gtk_theme = gtk::IconTheme::for_display(&display);
    let base = rn::dirs::runtime().join("rn-icons");
    let mut search_path: Vec<PathBuf> = gtk_theme
        .search_path()
        .into_iter()
        .filter(|dir| *dir != base)
        .collect();
    let themes = Themes::load(theme, &search_path);
    if let Err(error) = write_gtk_theme(&themes, &base.join(GTK_THEME)) {
        eprintln!("rn: icon theme for GTK: {error}");
    }
    // Setting the path makes GTK read its theme again.
    search_path.insert(0, base);
    gtk_theme.set_search_path(&search_path.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    gtk::Settings::for_display(&display).set_gtk_icon_theme_name(Some(GTK_THEME));
    ICONS.with_borrow_mut(|icons| {
        *icons = Icons {
            themes: Some(themes),
            ..Icons::default()
        }
    });
}

/// Links GTK's widget icons from `themes` into `dir`, a theme of its own.
fn write_gtk_theme(themes: &Themes, dir: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("icons"))?;
    std::fs::write(dir.join("index.theme"), GTK_INDEX)?;
    for name in GTK_ICONS {
        let Some(file) = themes.find(&[name], DEFAULT_SIZE, 1) else {
            continue;
        };
        let file_name = file.file_name().unwrap_or_default().to_string_lossy();
        let suffix = [".symbolic.png", ".png", ".svg", ".xpm"]
            .into_iter()
            .find(|suffix| file_name.ends_with(suffix))
            .unwrap_or_default();
        std::os::unix::fs::symlink(&file, dir.join("icons").join(format!("{name}{suffix}")))?;
    }
    Ok(())
}

/// Shows the first of `names` a theme has in `image`, or what GTK shows
/// for them.
pub fn set(image: &gtk::Image, names: &[&str]) {
    let size = match image.pixel_size() {
        -1 => DEFAULT_SIZE,
        size => size,
    };
    match find(names, size, image.scale_factor()) {
        Some(icon) => image.set_paintable(Some(&icon)),
        None => image.set_from_gicon(&gio::ThemedIcon::from_names(names)),
    }
}

/// Shows the icon of files of `content_type` in `image`.
pub fn set_for_type(image: &gtk::Image, content_type: &str) {
    if content_type == "inode/directory" {
        return set(image, &["folder"]);
    }
    let icon = gio::content_type_get_icon(content_type);
    match icon.downcast_ref::<gio::ThemedIcon>() {
        Some(themed) => {
            let names = themed.names();
            set(image, &names.iter().map(|n| n.as_str()).collect::<Vec<_>>());
        }
        None => image.set_from_gicon(&icon),
    }
}

/// An image of the first of `names` a theme has, at GTK's default size.
pub fn image(names: &[&str]) -> gtk::Image {
    let image = gtk::Image::new();
    set(&image, names);
    image
}

/// The first of `names` a theme has, `size` pixels at `scale`.
pub fn find(names: &[&str], size: i32, scale: i32) -> Option<gtk::IconPaintable> {
    ICONS.with_borrow_mut(|icons| {
        let key = (names.join("\n"), size, scale);
        let path = match icons.found.get(&key) {
            Some(path) => path.clone(),
            None => {
                let path = icons.themes.as_ref()?.find(names, size, scale);
                icons.found.insert(key, path.clone());
                path
            }
        };
        Some(icons.load(&path?, size, scale))
    })
}

/// The image file at `path` as an icon, `size` pixels.
pub fn file(path: &Path, size: i32, scale: i32) -> gtk::IconPaintable {
    ICONS.with_borrow_mut(|icons| icons.load(path, size, scale))
}

impl Icons {
    fn load(&mut self, path: &Path, size: i32, scale: i32) -> gtk::IconPaintable {
        let key = (path.to_path_buf(), size, scale);
        if self.loaded.len() >= KEPT && !self.loaded.contains_key(&key) {
            self.loaded.clear();
        }
        // Read and drawn by GTK when first shown, not here.
        self.loaded
            .entry(key)
            .or_insert_with(|| {
                gtk::IconPaintable::for_file(&gio::File::for_path(path), size, scale)
            })
            .clone()
    }
}
