//! Icon files by name, chosen the way GTK 4.24 chooses them, read from the
//! themes' `icon-theme.cache` files mapped from disk. GTK itself copies the
//! name of every icon in the theme and those it inherits into memory: about
//! 11 MB for Papirus.

use memmap2::Mmap;
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

const XPM: u16 = 1;
const SVG: u16 = 2;
const PNG: u16 = 4;
const SYMBOLIC_PNG: u16 = 16;

/// `notify-send`'s option for rn's own icon, as a file: asked for by name,
/// dunst takes the one of 16 pixels and enlarges it to 32.
pub fn notify_option() -> String {
    let files = crate::apps::data_dirs()
        .into_iter()
        .map(|dir| dir.join("icons/hicolor/32x32/apps/rn.png"));
    files
        .filter(|file| file.is_file())
        .find_map(|file| Some(format!("--icon={}", file.to_str()?)))
        .unwrap_or_else(|| "--icon=rn".into())
}

/// The icon themes in GTK's order: the chosen one, what it inherits depth
/// first, then hicolor.
pub struct Themes {
    roots: Vec<Root>,
    themes: Vec<Theme>,
    /// Search path directories without a cache, for icons outside themes.
    loose: Vec<PathBuf>,
}

/// A theme's directory in one search path directory.
struct Root {
    path: PathBuf,
    cache: Option<Cache>,
}

#[derive(Default)]
struct Theme {
    subdirs: Vec<String>,
    sizes: Vec<Size>,
    dirs: Vec<Dir>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    kind: Kind,
    size: i32,
    min: i32,
    max: i32,
    threshold: i32,
    scale: i32,
}

/// A theme subdirectory in one root. As in GTK, a theme also looks in the
/// roots of the themes inserted before it.
struct Dir {
    subdir: usize,
    root: usize,
    size: usize,
    /// The subdirectory's index in the root's cache.
    cached: Option<u16>,
}

impl Themes {
    /// `theme` and what it inherits, from GTK's icon search path.
    pub fn load(theme: &str, search_path: &[PathBuf]) -> Self {
        let mut themes = Self {
            roots: Vec::new(),
            themes: Vec::new(),
            loose: Vec::new(),
        };
        let mut names = Vec::new();
        themes.insert(theme, search_path, &mut names);
        themes.insert("hicolor", search_path, &mut names);
        themes.loose = search_path
            .iter()
            .filter(|dir| dir.is_dir() && Cache::open(dir).is_none())
            .cloned()
            .collect();
        themes
    }

    fn insert(&mut self, name: &str, search_path: &[PathBuf], names: &mut Vec<String>) {
        if names.iter().any(|known| known == name) {
            return;
        }
        let mut index = None;
        for dir in search_path {
            let path = dir.join(name);
            if !path.is_dir() {
                continue;
            }
            if index.is_none() {
                index = std::fs::read_to_string(path.join("index.theme")).ok();
            }
            let cache = Cache::open(&path);
            self.roots.push(Root { path, cache });
        }
        let Some(index) = index else { return };
        let index = Ini::parse(&index);
        let Some(dirs) = index.list("Icon Theme", "Directories") else {
            return;
        };
        names.push(name.into());
        let mut theme = Theme::default();
        let scaled = index.list("Icon Theme", "ScaledDirectories");
        for subdir in dirs.into_iter().chain(scaled.into_iter().flatten()) {
            theme.add(&index, subdir, &self.roots);
        }
        self.themes.push(theme);
        for parent in index.list("Icon Theme", "Inherits").unwrap_or_default() {
            self.insert(parent, search_path, names);
        }
    }

    /// The file GTK would show for the first of `names` a theme has, `size`
    /// pixels at `scale`, in a left-to-right window. None when no theme has
    /// any: GTK may still have one built in, or shows `image-missing`.
    pub fn find(&self, names: &[&str], size: i32, scale: i32) -> Option<PathBuf> {
        let names: Vec<String> = names
            .iter()
            .flat_map(|name| [format!("{name}-ltr"), (*name).to_string()])
            .collect();
        self.choose(&names, size, scale)
    }

    fn choose(&self, names: &[String], size: i32, scale: i32) -> Option<PathBuf> {
        let hits: Vec<Vec<Vec<(u16, u16)>>> = names.iter().map(|name| self.hits(name)).collect();
        // A symbolic icon inherited beats a full-colour one in the theme.
        let symbolic = names.iter().take_while(|name| is_symbolic(name)).count();
        for theme in &self.themes {
            for i in 0..symbolic {
                if let Some(path) = self.lookup(theme, &names[i], &hits[i], size, scale) {
                    return Some(path);
                }
            }
        }
        for theme in &self.themes {
            for (name, hits) in names.iter().zip(&hits) {
                if let Some(path) = self.lookup(theme, name, hits, size, scale) {
                    return Some(path);
                }
            }
        }
        names.iter().find_map(|name| self.loose(name))
    }

    /// Each root's cached subdirectories holding `name`, with its suffixes.
    fn hits(&self, name: &str) -> Vec<Vec<(u16, u16)>> {
        let symbolic = format!("{name}.symbolic");
        self.roots
            .iter()
            .map(|root| {
                let Some(cache) = &root.cache else {
                    return Vec::new();
                };
                let mut hits = cache.images(name);
                // `foo.symbolic.png` is listed as `foo.symbolic` with PNG.
                for (dir, flags) in cache.images(&symbolic) {
                    if flags & PNG == 0 {
                        continue;
                    }
                    let flags = (flags & !PNG) | SYMBOLIC_PNG;
                    match hits.iter_mut().find(|(known, _)| *known == dir) {
                        Some((_, known)) => *known |= flags,
                        None => hits.push((dir, flags)),
                    }
                }
                hits
            })
            .collect()
    }

    fn lookup(
        &self,
        theme: &Theme,
        name: &str,
        hits: &[Vec<(u16, u16)>],
        size: i32,
        scale: i32,
    ) -> Option<PathBuf> {
        // Each size takes the icon from the first directory listing it.
        let mut first: Vec<Option<(&Dir, u16)>> = vec![None; theme.sizes.len()];
        for dir in &theme.dirs {
            if first[dir.size].is_some() {
                continue;
            }
            let root = &self.roots[dir.root];
            let flags = match dir.cached {
                Some(index) => hits[dir.root]
                    .iter()
                    .find(|(cached, _)| *cached == index)
                    .map_or(0, |(_, flags)| *flags),
                None => file_flags(&root.path.join(&theme.subdirs[dir.subdir]), name),
            };
            if flags != 0 {
                first[dir.size] = Some((dir, flags));
            }
        }
        let mut best: Option<(&Size, i32, &Dir, u16)> = None;
        for (dir_size, found) in theme.sizes.iter().zip(first) {
            let Some((dir, flags)) = found else { continue };
            let Some(suffix) = best_suffix(flags) else {
                continue;
            };
            let difference = dir_size.difference(size, scale);
            if best.is_none_or(|(known, known_difference, ..)| {
                dir_size.beats(difference, known, known_difference, size, scale)
            }) {
                best = Some((dir_size, difference, dir, suffix));
            }
        }
        let (_, _, dir, suffix) = best?;
        let subdir = &theme.subdirs[dir.subdir];
        Some(
            self.roots[dir.root]
                .path
                .join(subdir)
                .join(format!("{name}{}", extension(suffix))),
        )
    }

    /// An image directly in a search path directory: SVG unless there is a
    /// PNG.
    fn loose(&self, name: &str) -> Option<PathBuf> {
        let mut svg = None;
        let mut other: Option<(u16, PathBuf)> = None;
        for dir in &self.loose {
            let path = dir.join(format!("{name}.svg"));
            if svg.is_none() && path.is_file() {
                svg = Some(path);
            }
            for suffix in [SYMBOLIC_PNG, PNG, XPM] {
                let path = dir.join(format!("{name}{}", extension(suffix)));
                if other.as_ref().is_none_or(|(known, _)| suffix > *known) && path.is_file() {
                    other = Some((suffix, path));
                }
            }
        }
        match (svg, other) {
            (Some(svg), other) if other.as_ref().is_none_or(|(suffix, _)| *suffix < PNG) => {
                Some(svg)
            }
            (_, other) => other.map(|(_, path)| path),
        }
    }
}

impl Theme {
    fn add(&mut self, index: &Ini, subdir: &str, roots: &[Root]) {
        let int = |key| {
            index
                .get(subdir, key)
                .and_then(|v| v.trim().parse::<i32>().ok())
        };
        let Some(size) = int("Size") else { return };
        let kind = match index.get(subdir, "Type") {
            Some("Fixed") => Kind::Fixed,
            Some("Scalable") => Kind::Scalable,
            _ => Kind::Threshold,
        };
        let new = Size {
            kind,
            size,
            min: int("MinSize").unwrap_or(size),
            max: int("MaxSize").unwrap_or(size),
            threshold: int("Threshold").unwrap_or(2),
            scale: int("Scale").unwrap_or(1),
        };
        let size = match self.sizes.iter().position(|known| *known == new) {
            Some(i) => i,
            None => {
                self.sizes.push(new);
                self.sizes.len() - 1
            }
        };
        self.subdirs.push(subdir.into());
        for (i, root) in roots.iter().enumerate() {
            let cached = match &root.cache {
                // A cache without the subdirectory lists nothing there.
                Some(cache) => match cache.dir_index(subdir) {
                    Some(index) => Some(index),
                    None => continue,
                },
                None if root.path.join(subdir).is_dir() => None,
                None => continue,
            };
            self.dirs.push(Dir {
                subdir: self.subdirs.len() - 1,
                root: i,
                size,
                cached,
            });
        }
    }
}

impl Size {
    /// How far the directory's sizes are from `size` at `scale`.
    fn difference(&self, size: i32, scale: i32) -> i32 {
        let scaled = size * scale;
        match self.kind {
            Kind::Fixed => (scaled - self.size * self.scale).abs(),
            Kind::Scalable if scaled < self.min * self.scale => self.min * self.scale - scaled,
            // GTK compares the unscaled size here.
            Kind::Scalable if size > self.max * self.scale => scaled - self.max * self.scale,
            Kind::Scalable => 0,
            Kind::Threshold => {
                let min = (self.size - self.threshold) * self.scale;
                let max = (self.size + self.threshold) * self.scale;
                if scaled < min {
                    min - scaled
                } else if scaled > max {
                    scaled - max
                } else {
                    0
                }
            }
        }
    }

    /// Whether this directory is a better match than `other`, as GTK's
    /// `compare_dir_size_matches`.
    fn beats(
        &self,
        difference: i32,
        other: &Size,
        other_difference: i32,
        size: i32,
        scale: i32,
    ) -> bool {
        if difference == 0 {
            if other_difference != 0 {
                return true;
            }
        } else {
            // Scaling down beats scaling up.
            if self.size >= size && other.size < size {
                return true;
            }
            if self.size < size && other.size >= size {
                return false;
            }
            if difference != other_difference {
                return difference < other_difference;
            }
        }
        if (self.scale == scale) != (other.scale == scale) {
            return self.scale == scale;
        }
        if (self.kind == Kind::Scalable) != (other.kind == Kind::Scalable) {
            return other.kind == Kind::Scalable;
        }
        (size * scale - self.size * self.scale).abs()
            <= (size * scale - other.size * other.scale).abs()
    }
}

fn is_symbolic(name: &str) -> bool {
    ["-symbolic", "-symbolic-ltr", "-symbolic-rtl"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

fn best_suffix(flags: u16) -> Option<u16> {
    [SYMBOLIC_PNG, PNG, SVG, XPM]
        .into_iter()
        .find(|suffix| flags & suffix != 0)
}

fn extension(suffix: u16) -> &'static str {
    match suffix {
        SYMBOLIC_PNG => ".symbolic.png",
        PNG => ".png",
        SVG => ".svg",
        _ => ".xpm",
    }
}

/// The suffixes of `name`'s files in a directory no cache covers.
fn file_flags(dir: &Path, name: &str) -> u16 {
    [SYMBOLIC_PNG, PNG, SVG, XPM]
        .into_iter()
        .filter(|suffix| dir.join(format!("{name}{}", extension(*suffix))).is_file())
        .fold(0, |flags, suffix| flags | suffix)
}

/// `index.theme`: `[section]` and `key=value` lines; a later key wins.
struct Ini<'a>(HashMap<(&'a str, &'a str), &'a str>);

impl<'a> Ini<'a> {
    fn parse(text: &'a str) -> Self {
        let mut section = "";
        let mut values = HashMap::new();
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name;
            } else if let Some((key, value)) = line.split_once('=') {
                values.insert((section, key.trim()), value.trim());
            }
        }
        Self(values)
    }

    fn get(&self, section: &str, key: &str) -> Option<&'a str> {
        self.0.get(&(section, key)).copied()
    }

    fn list(&self, section: &str, key: &str) -> Option<Vec<&'a str>> {
        let value = self.get(section, key)?;
        Some(
            value
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect(),
        )
    }
}

/// A theme's `icon-theme.cache`, as `gtk-update-icon-cache` writes it: big
/// endian, a hash of icon names, each with the directories holding it.
struct Cache(Mmap);

impl Cache {
    /// The cache, unless it is missing, older than the theme's directory or
    /// of another version: GTK then reads the directories.
    fn open(dir: &Path) -> Option<Self> {
        let path = dir.join("icon-theme.cache");
        let modified = |path: &Path| path.metadata().and_then(|m| m.modified()).ok();
        if modified(&path)? < modified(dir)? {
            return None;
        }
        let file = File::open(&path).ok()?;
        // SAFETY: gtk-update-icon-cache replaces the cache by rename, never
        // writing it in place, so the mapped file does not change under us.
        let cache = Self(unsafe { Mmap::map(&file) }.ok()?);
        (cache.u16(0)? == 1).then_some(cache)
    }

    fn u16(&self, at: usize) -> Option<u16> {
        Some(u16::from_be_bytes(self.0.get(at..at + 2)?.try_into().ok()?))
    }

    /// A big-endian word at `at`, as an offset; `u32::MAX` ends a chain.
    fn u32(&self, at: usize) -> Option<usize> {
        Some(u32::from_be_bytes(self.0.get(at..at + 4)?.try_into().ok()?) as usize)
    }

    fn str(&self, at: usize) -> Option<&[u8]> {
        let rest = self.0.get(at..)?;
        Some(&rest[..memchr::memchr(0, rest)?])
    }

    fn dir_index(&self, subdir: &str) -> Option<u16> {
        let list = self.u32(8)?;
        (0..self.u32(list)?).find_map(|i| {
            let name = self.str(self.u32(list + 4 + 4 * i)?)?;
            (name == subdir.as_bytes())
                .then(|| u16::try_from(i).ok())
                .flatten()
        })
    }

    /// The directories holding `name`, each with its suffix flags.
    fn images(&self, name: &str) -> Vec<(u16, u16)> {
        self.find(name.as_bytes()).unwrap_or_default()
    }

    fn find(&self, name: &[u8]) -> Option<Vec<(u16, u16)>> {
        let hash = self.u32(4)?;
        let buckets = self.u32(hash)?;
        if buckets == 0 {
            return None;
        }
        let mut icon = self.u32(hash + 4 + 4 * (name_hash(name) as usize % buckets))?;
        // A damaged cache could loop; no chain is longer than the file.
        for _ in 0..self.0.len() / 12 {
            if icon == u32::MAX as usize {
                return None;
            }
            if self.str(self.u32(icon + 4)?)? == name {
                let list = self.u32(icon + 8)?;
                return (0..self.u32(list)?)
                    .map(|i| Some((self.u16(list + 4 + 8 * i)?, self.u16(list + 6 + 8 * i)?)))
                    .collect();
            }
            icon = self.u32(icon)?;
        }
        None
    }
}

/// gtk-update-icon-cache's hash, over signed bytes.
fn name_hash(name: &[u8]) -> u32 {
    let mut bytes = name.iter().map(|&b| b as i8 as u32);
    let Some(first) = bytes.next() else { return 0 };
    bytes.fold(first, |h, b| (h << 5).wrapping_sub(h).wrapping_add(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rn-icons-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }

    fn theme(root: &Path, name: &str, inherits: &str, dirs: &[(&str, &str)]) {
        let names: Vec<&str> = dirs.iter().map(|(dir, _)| *dir).collect();
        let mut index = format!(
            "[Icon Theme]\nName={name}\nInherits={inherits}\nDirectories={},\n",
            names.join(",")
        );
        for (dir, keys) in dirs {
            index.push_str(&format!("\n[{dir}]\n{}\n", keys.replace(';', "\n")));
        }
        fs::create_dir_all(root.join(name)).unwrap();
        fs::write(root.join(name).join("index.theme"), index).unwrap();
    }

    #[test]
    fn picks_the_file_gtk_would() {
        let root = dir("pick");
        let loose = dir("pick-loose");
        theme(
            &root,
            "main",
            "parent",
            &[
                ("16x16/apps", "Size=16;Type=Fixed"),
                ("32x32/apps", "Size=32;Type=Fixed"),
                (
                    "scalable/apps",
                    "Size=48;MinSize=8;MaxSize=512;Type=Scalable",
                ),
                ("48x48/apps", "Size=48;Type=Fixed"),
            ],
        );
        theme(
            &root,
            "parent",
            "",
            &[("symbolic", "Size=16;MinSize=8;MaxSize=512;Type=Scalable")],
        );
        theme(
            &root,
            "hicolor",
            "",
            &[("32x32/apps", "Size=32;Type=Fixed")],
        );
        for file in [
            "main/16x16/apps/editor.svg",
            "main/32x32/apps/editor.svg",
            "main/32x32/apps/editor.png",
            "main/scalable/apps/editor.svg",
            "main/16x16/apps/small.svg",
            "main/48x48/apps/large.svg",
            "main/scalable/apps/arrow.svg",
            "main/32x32/apps/go-next.svg",
            "main/32x32/apps/go-next-ltr.svg",
            "parent/symbolic/arrow-symbolic.svg",
            "hicolor/32x32/apps/vendor.png",
        ] {
            touch(&root.join(file));
        }
        touch(&loose.join("pixmap.xpm"));
        touch(&loose.join("pixmap.svg"));
        let themes = Themes::load("main", &[root.clone(), loose.clone()]);
        let find = |names: &[&str], size| themes.find(names, size, 1);
        let at = |path: &str| Some(root.join(path));

        // An exact fixed size beats a scalable one, PNG beats SVG.
        assert_eq!(find(&["editor"], 32), at("main/32x32/apps/editor.png"));
        // Scaling down beats scaling up.
        assert_eq!(
            find(&["large", "small"], 24),
            at("main/48x48/apps/large.svg")
        );
        assert_eq!(find(&["small"], 24), at("main/16x16/apps/small.svg"));
        // An inherited symbolic icon beats the theme's full-colour one.
        assert_eq!(
            find(&["arrow-symbolic", "arrow"], 16),
            at("parent/symbolic/arrow-symbolic.svg")
        );
        assert_eq!(find(&["arrow"], 16), at("main/scalable/apps/arrow.svg"));
        // The left-to-right variant first, as GTK asks for it.
        assert_eq!(
            find(&["go-next"], 32),
            at("main/32x32/apps/go-next-ltr.svg")
        );
        assert_eq!(
            find(&["missing", "vendor"], 32),
            at("hicolor/32x32/apps/vendor.png")
        );
        // Outside themes, SVG beats XPM.
        assert_eq!(find(&["pixmap"], 32), Some(loose.join("pixmap.svg")));
        assert_eq!(find(&["missing"], 32), None);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(loose).unwrap();
    }

    /// An `icon-theme.cache` listing `icons` as (name, directory, flags).
    fn cache(dirs: &[&str], icons: &[(&str, u16, u16)]) -> Vec<u8> {
        let buckets = 3u32;
        let hash = 12u32;
        let nodes = hash + 4 + 4 * buckets;
        let lists = nodes + 12 * icons.len() as u32;
        let strings = lists + 12 * icons.len() as u32;
        let mut text = Vec::new();
        let mut string = |s: &str| {
            let at = strings + text.len() as u32;
            text.extend_from_slice(s.as_bytes());
            text.push(0);
            at
        };
        let names: Vec<u32> = icons.iter().map(|(name, ..)| string(name)).collect();
        let dir_names: Vec<u32> = dirs.iter().map(|d| string(d)).collect();
        let dir_list = strings + text.len() as u32;
        let mut heads = vec![u32::MAX; buckets as usize];
        let mut next = vec![u32::MAX; icons.len()];
        for (i, (name, ..)) in icons.iter().enumerate() {
            let bucket = (name_hash(name.as_bytes()) % buckets) as usize;
            next[i] = heads[bucket];
            heads[bucket] = nodes + 12 * i as u32;
        }
        let mut out = Vec::new();
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&hash.to_be_bytes());
        out.extend_from_slice(&dir_list.to_be_bytes());
        out.extend_from_slice(&buckets.to_be_bytes());
        heads
            .iter()
            .for_each(|h| out.extend_from_slice(&h.to_be_bytes()));
        for i in 0..icons.len() {
            for value in [next[i], names[i], lists + 12 * i as u32] {
                out.extend_from_slice(&value.to_be_bytes());
            }
        }
        for (_, dir, flags) in icons {
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(&dir.to_be_bytes());
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&0u32.to_be_bytes());
        }
        out.extend_from_slice(&text);
        out.extend_from_slice(&(dirs.len() as u32).to_be_bytes());
        dir_names
            .iter()
            .for_each(|d| out.extend_from_slice(&d.to_be_bytes()));
        out
    }

    #[test]
    fn reads_a_current_cache_and_ignores_a_stale_one() {
        let root = dir("cache");
        theme(
            &root,
            "main",
            "",
            &[
                ("16x16/actions", "Size=16;Type=Fixed"),
                ("32x32/apps", "Size=32;Type=Fixed"),
            ],
        );
        touch(&root.join("main/32x32/apps/on-disk.svg"));
        let dirs = ["16x16/actions", "32x32/apps"];
        let entries = [
            ("listed", 1, SVG),
            ("pin.symbolic", 0, PNG),
            ("pin", 0, SVG),
        ];
        fs::write(root.join("main/icon-theme.cache"), cache(&dirs, &entries)).unwrap();
        let path = |p: &str| Some(root.join("main").join(p));

        let themes = Themes::load("main", std::slice::from_ref(&root));
        // Read from the cache, not the directory.
        assert_eq!(
            themes.find(&["listed"], 32, 1),
            path("32x32/apps/listed.svg")
        );
        assert_eq!(themes.find(&["on-disk"], 32, 1), None);
        // `pin.symbolic.png` beats `pin.svg`.
        assert_eq!(
            themes.find(&["pin"], 16, 1),
            path("16x16/actions/pin.symbolic.png")
        );

        // A change to the theme's directory after the cache makes it stale.
        std::thread::sleep(std::time::Duration::from_millis(20));
        touch(&root.join("main/newer"));
        let themes = Themes::load("main", std::slice::from_ref(&root));
        assert_eq!(themes.find(&["listed"], 32, 1), None);
        assert_eq!(
            themes.find(&["on-disk"], 32, 1),
            path("32x32/apps/on-disk.svg")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_cache_finds_nothing_without_panicking() {
        let root = dir("damaged");
        theme(&root, "main", "", &[("32x32/apps", "Size=32;Type=Fixed")]);
        let mut bytes = cache(&["32x32/apps"], &[("app", 0, SVG)]);
        for cut in [4, 13, 30, bytes.len() - 3] {
            fs::write(root.join("main/icon-theme.cache"), &bytes[..cut]).unwrap();
            assert_eq!(
                Themes::load("main", std::slice::from_ref(&root)).find(&["app"], 32, 1),
                None
            );
        }
        // An image list at an offset past the end, near `u32::MAX`.
        let mut far = bytes.clone();
        far[36..40].copy_from_slice(&0xffff_fff0u32.to_be_bytes());
        fs::write(root.join("main/icon-theme.cache"), &far).unwrap();
        assert_eq!(
            Themes::load("main", std::slice::from_ref(&root)).find(&["app"], 32, 1),
            None
        );
        // A chain that points at itself, walked for a name in its bucket.
        bytes[28..32].copy_from_slice(&28u32.to_be_bytes());
        fs::write(root.join("main/icon-theme.cache"), &bytes).unwrap();
        let bucket = |name: &str| name_hash(name.as_bytes()) % 3;
        let other = (0..)
            .map(|i| format!("other{i}"))
            .find(|name| bucket(name) == bucket("app"))
            .unwrap();
        let themes = Themes::load("main", std::slice::from_ref(&root));
        assert_eq!(themes.find(&[&other], 32, 1), None);
        fs::remove_dir_all(root).unwrap();
    }
}
