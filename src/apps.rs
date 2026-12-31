//! Applications from desktop entries, and launching them.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The terminal a `Terminal=true` entry runs in.
const TERMINAL: &[&str] = &["foot", "-e"];

#[derive(PartialEq, Eq)]
pub struct App {
    pub name: String,
    /// GenericName, else Comment: the row's subtitle.
    pub subtitle: String,
    /// An icon name, or an absolute path.
    pub icon: String,
    /// Name, subtitle and keywords, for matching.
    pub haystack: String,
    exec: String,
    program: Option<crate::files::FileId>,
    terminal: bool,
    /// The desktop id: the entry's path below `applications/`, with / as -.
    id: String,
    /// The entry file, for `%k`.
    path: PathBuf,
}

impl crate::rank::Item for App {
    fn name(&self) -> &str {
        &self.name
    }
    fn haystack(&self) -> &str {
        &self.haystack
    }
}

/// rn's own desktop entry, for other menus: rn itself is already open.
const OWN_ENTRY: &str = "rn.desktop";

/// Every entry to show, from the data directories in priority order; an
/// entry id found again in a later directory is the same app and skipped.
pub fn load() -> Vec<App> {
    desktop_entries().0
}

/// Applications and the directories to monitor, including missing XDG roots.
pub fn scan() -> (Vec<App>, Vec<PathBuf>) {
    let (mut apps, dirs) = desktop_entries();
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    for app in &mut apps {
        app.program = app.resolve_program(&path);
    }
    (apps, dirs)
}

fn desktop_entries() -> (Vec<App>, Vec<PathBuf>) {
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .map(str::to_lowercase)
        .collect();
    load_from(data_dirs(), &desktops)
}

fn load_from(dirs: Vec<PathBuf>, desktops: &[String]) -> (Vec<App>, Vec<PathBuf>) {
    let mut directories = Vec::new();
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let root = dir.join("applications");
        let mut files = Vec::new();
        collect(&root, &mut files, &mut directories);
        for file in files {
            let Ok(relative) = file.strip_prefix(&root) else {
                continue;
            };
            let id = relative.to_string_lossy().replace('/', "-");
            if id == OWN_ENTRY || !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            if let Some(mut app) = parse(&text, &file, desktops) {
                app.id = id;
                app.icon = usable_icon(app.icon);
                apps.push(app);
            }
        }
    }
    apps.sort_by_cached_key(|a| a.name.to_lowercase());
    (apps, directories)
}

pub(crate) fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(system.split(':').map(PathBuf::from))
        .collect()
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>, directories: &mut Vec<PathBuf>) {
    directories.push(dir.to_owned());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(&path, files, directories);
        } else if path.extension().is_some_and(|e| e == "desktop") {
            files.push(path);
        }
    }
}

/// The `[Desktop Entry]` group of an entry to show; `None` for one hidden
/// from this desktop or whose program is missing. Its id is the file's name,
/// as for an entry directly in `applications/`.
pub fn parse(text: &str, path: &Path, desktops: &[String]) -> Option<App> {
    let mut group = false;
    let (mut name, mut generic, mut comment, mut keywords) = (None, None, None, None);
    let (mut icon, mut exec, mut try_exec) = (None, None, None);
    let mut terminal = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            group = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| group) else {
            continue;
        };
        let value = unescape(value.trim());
        match key.trim() {
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" if value == "true" => return None,
            "OnlyShowIn" if !shown_in(&value, desktops) => return None,
            "NotShowIn" if shown_in(&value, desktops) => return None,
            "Name" => name = Some(value),
            "GenericName" => generic = Some(value),
            "Comment" => comment = Some(value),
            "Keywords" => keywords = Some(value.replace(';', " ")),
            "Icon" => icon = Some(value),
            "Exec" => exec = Some(value),
            "TryExec" => try_exec = Some(value),
            "Terminal" => terminal = value == "true",
            _ => {}
        }
    }
    if try_exec.is_some_and(|program| !installed(&program)) {
        return None;
    }
    let name = name?;
    let subtitle = generic.or(comment).unwrap_or_default();
    let haystack = format!("{name} {subtitle} {}", keywords.unwrap_or_default());
    Some(App {
        name,
        subtitle,
        icon: icon.unwrap_or_else(|| "application-x-executable".into()),
        haystack,
        exec: exec?,
        program: None,
        terminal,
        id: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        path: path.to_path_buf(),
    })
}

/// A value's string escapes: `\s`, `\n`, `\t`, `\r` and `\\`. They come
/// before `Exec`'s own quoting, so `\\"` in the file is `\"` to `split`.
/// Any other backslash is kept, for `split` and for lists (`\;`).
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    out
}

fn shown_in(list: &str, desktops: &[String]) -> bool {
    list.split(';')
        .any(|d| !d.is_empty() && desktops.contains(&d.to_lowercase()))
}

fn installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

impl App {
    /// The command line from `Exec`, field codes expanded: files and URLs
    /// are dropped (none is given), `%i`, `%c` and `%k` filled in.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = Vec::new();
        for word in split(&self.exec) {
            match word.as_str() {
                "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
                "%i" => argv.extend(["--icon".into(), self.icon.clone()]),
                _ => argv.push(expand(&word, self)),
            }
        }
        argv
    }

    /// Starts the app detached from the daemon: not its child, in a session
    /// of its own, in the home directory, without the variables in `unset`.
    pub fn launch(&self, unset: &[&str]) -> io::Result<()> {
        let mut argv = self.argv();
        if self.terminal {
            argv.splice(0..0, TERMINAL.iter().map(|s| s.to_string()));
        }
        if argv.is_empty() {
            return Err(io::Error::other("the entry has no command"));
        }
        spawn_detached(&argv, unset)
    }

    /// Resolve once per desktop scan, outside the file search rendering loop.
    fn resolve_program(&self, path: &std::ffi::OsStr) -> Option<crate::files::FileId> {
        let argv = self.argv();
        let program = argv.first()?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let executable = |file: PathBuf| {
            let meta = home.join(file).metadata().ok()?;
            crate::files::FileId::executable(&meta)
        };
        if program.contains('/') {
            executable(program.into())
        } else {
            std::env::split_paths(path).find_map(|dir| executable(dir.join(program)))
        }
    }

    pub fn runs(&self, program: crate::files::FileId) -> bool {
        self.program == Some(program)
    }

    /// The key frecency is kept under: the desktop id.
    pub fn key(&self) -> String {
        format!("app:{}", self.id)
    }

    /// The desktop id without `.desktop`, as `[quick]` names an app.
    pub fn id(&self) -> &str {
        self.id.strip_suffix(".desktop").unwrap_or(&self.id)
    }
}

/// Starts `argv` detached from the daemon: not its child, in a session of
/// its own, in the home directory, without the variables in `unset`, so it
/// outlives the daemon and leaves no zombie.
pub fn spawn_detached(argv: &[String], unset: &[&str]) -> io::Result<()> {
    spawn_detached_in(
        argv,
        unset,
        std::env::var_os("HOME").as_deref().map(Path::new),
    )
}

/// `spawn_detached`, started in `dir`.
pub fn spawn_detached_in(argv: &[String], unset: &[&str], dir: Option<&Path>) -> io::Result<()> {
    let Some((program, args)) = argv.split_first() else {
        return Err(io::Error::other("nothing to run"));
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    for name in unset {
        command.env_remove(name);
    }
    // SAFETY: fork, setsid and _exit are async-signal-safe. The middle
    // process exits at once and is reaped below, so the app is not the
    // daemon's child and leaves no zombie when it ends.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            match libc::fork() {
                -1 => return Err(io::Error::last_os_error()),
                0 => {}
                _ => libc::_exit(0),
            }
            libc::setsid();
            Ok(())
        });
    }
    command.spawn()?.wait().map(drop)
}

/// `icon`, or for an image file that does not exist (an entry naming an icon
/// theme that is not installed), the file's stem as a theme icon name:
/// `/usr/share/icons/Humanity/devices/48/printer.svg` becomes `printer`.
fn usable_icon(icon: String) -> String {
    if !icon.starts_with('/') || Path::new(&icon).exists() {
        return icon;
    }
    Path::new(&icon)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "application-x-executable".into())
}

/// `%c`, `%k` and `%%` inside a word.
fn expand(word: &str, app: &App) -> String {
    let mut out = String::new();
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('c') => out.push_str(&app.name),
            Some('k') => out.push_str(&app.path.to_string_lossy()),
            _ => {}
        }
    }
    out
}

/// Splits `Exec` into words: spaces separate them, double quotes group them,
/// and a backslash inside quotes takes the next character as it is.
fn split(exec: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started) = (false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => word.extend(chars.next()),
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_icon_files_fall_back_to_a_theme_name() {
        let missing = "/usr/share/icons/Nowhere/devices/48/printer.svg";
        assert_eq!(usable_icon(missing.into()), "printer");
        assert_eq!(usable_icon("firefox".into()), "firefox");
        let here = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert_eq!(usable_icon(here.into()), here);
    }

    fn app(exec: &str) -> App {
        parse(
            &format!("[Desktop Entry]\nType=Application\nName=Fire\nIcon=fire\nExec={exec}\n"),
            Path::new("/apps/fire.desktop"),
            &["sway".into()],
        )
        .unwrap()
    }

    #[test]
    fn desktop_command_matches_only_the_first_executable_on_path_and_its_links() {
        let root = std::env::temp_dir().join(format!("rn-app-path-{}", std::process::id()));
        let dirs = ["first", "bin", "build"].map(|name| root.join(name));
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
        }
        let path = std::env::join_paths(&dirs).unwrap();
        std::fs::write(dirs[0].join("tool"), "plain").unwrap();
        let installed = dirs[1].join("tool");
        let local = dirs[2].join("tool");
        for file in [&installed, &local] {
            crate::testing::write_script(file, "#!/bin/sh\n");
        }
        let link = root.join("alias");
        std::os::unix::fs::symlink(&installed, &link).unwrap();
        let mut entry = app("tool %U");
        entry.program = entry.resolve_program(&path);
        let id = |file: &Path| crate::files::FileId::executable(&file.metadata().unwrap()).unwrap();
        assert!(entry.runs(id(&installed)));
        assert!(entry.runs(id(&link)));
        assert!(!entry.runs(id(&local)));
        assert_eq!(
            app(local.to_str().unwrap()).resolve_program(&path),
            Some(id(&local))
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exec_drops_file_codes_and_fills_in_the_rest() {
        assert_eq!(app("firefox %u").argv(), ["firefox"]);
        assert_eq!(
            app("x %i --title=%c").argv(),
            ["x", "--icon", "fire", "--title=Fire"]
        );
        assert_eq!(
            app(r#""/opt/my app/run" --a "b \"c\"" 100%%"#).argv(),
            ["/opt/my app/run", "--a", "b \"c\"", "100%"]
        );
        assert_eq!(app("x %k").argv(), ["x", "/apps/fire.desktop"]);
    }

    #[test]
    fn string_escapes_come_before_exec_quoting() {
        // As written by a launcher script that execs a path through sh.
        assert_eq!(
            app(r#"/bin/sh -c "exec \\"\\$1\\"" app "/home/me/.local/bin/app""#).argv(),
            [
                "/bin/sh",
                "-c",
                "exec \"$1\"",
                "app",
                "/home/me/.local/bin/app"
            ]
        );
        // Four backslashes in the file are one in the argument.
        assert_eq!(app(r#"echo "a\\\\b""#).argv(), ["echo", r"a\b"]);
        assert_eq!(app(r"echo a\sb").argv(), ["echo", "a", "b"]);
    }

    #[test]
    fn entries_of_one_file_name_in_two_folders_have_their_own_ids() {
        let dir = std::env::temp_dir().join(format!("rn-apps-{}", std::process::id()));
        for folder in ["", "other", "vendor"] {
            let folder = dir.join("applications").join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let entry = format!("[Desktop Entry]\nName={}\nExec=a\n", folder.display());
            std::fs::write(folder.join("demo.desktop"), entry).unwrap();
        }
        let (apps, _) = load_from(vec![dir.clone()], &[]);
        std::fs::remove_dir_all(&dir).unwrap();
        let mut ids: Vec<_> = apps.iter().map(App::id).collect();
        ids.sort();
        assert_eq!(ids, ["demo", "other-demo", "vendor-demo"]);
        let vendor = apps.iter().find(|a| a.id() == "vendor-demo").unwrap();
        assert!(vendor.name.ends_with("vendor"));
        assert_eq!(vendor.key(), "app:vendor-demo.desktop");
    }

    #[test]
    fn hidden_and_foreign_entries_are_left_out() {
        let entry = |extra: &str| {
            parse(
                &format!("[Desktop Entry]\nName=A\nExec=a\n{extra}\n[Desktop Action x]\nName=B\n"),
                Path::new("/a.desktop"),
                &["sway".into()],
            )
            .map(|a| a.name)
        };
        assert_eq!(entry(""), Some("A".into()));
        assert_eq!(entry("NoDisplay=true"), None);
        assert_eq!(entry("Hidden=true"), None);
        assert_eq!(entry("Type=Link"), None);
        assert_eq!(entry("OnlyShowIn=GNOME;KDE;"), None);
        assert_eq!(entry("OnlyShowIn=sway;"), Some("A".into()));
        assert_eq!(entry("NotShowIn=sway;"), None);
        assert_eq!(entry("TryExec=/no/such/program"), None);
    }
}
