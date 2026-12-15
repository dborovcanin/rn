//! A private sway for end-to-end tests: headless, in a directory of its own
//! with its own runtime, data, cache and config directories, so a test never
//! shows a window on the real screen, never touches the real clipboard, and
//! never talks to a daemon the user is running.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub const RN: &str = env!("CARGO_BIN_EXE_rn");

pub struct Session {
    pub dir: PathBuf,
    sway: Child,
    env: Vec<(String, String)>,
}

/// The daemon's memory, from `rn mem`.
#[derive(Debug, Clone, Copy)]
pub struct Mem {
    pub pss: f64,
    pub anon: f64,
}

impl Session {
    /// `start`, or `None` with a note when sway is not installed, so the
    /// feature tests pass on machines without it.
    pub fn try_start() -> Option<Self> {
        let found = std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("sway").is_file()));
        if !found {
            eprintln!("skipped: end-to-end tests need sway");
            return None;
        }
        Some(Self::start())
    }

    /// Starts sway on the headless backend and waits for its socket.
    pub fn start() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rn-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["runtime", "data", "cache", "config", "state", "home"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("runtime"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        std::fs::write(dir.join("sway.config"), "").unwrap();

        let base = |dir: &Path| -> Vec<(String, String)> {
            vec![
                ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
                // Its own home: the file index walks `~`.
                ("HOME".into(), path(dir, "home")),
                ("XDG_RUNTIME_DIR".into(), path(dir, "runtime")),
                ("XDG_DATA_HOME".into(), path(dir, "data")),
                ("XDG_CACHE_HOME".into(), path(dir, "cache")),
                ("XDG_CONFIG_HOME".into(), path(dir, "config")),
                ("XDG_STATE_HOME".into(), path(dir, "state")),
            ]
        };
        let sway = Command::new("sway")
            .arg("-c")
            .arg(dir.join("sway.config"))
            .env_clear()
            .envs(base(&dir))
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("end-to-end tests need sway installed");

        let runtime = dir.join("runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        let display = loop {
            let found = std::fs::read_dir(&runtime).ok().and_then(|entries| {
                entries.flatten().find_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    (name.starts_with("wayland-") && !name.ends_with(".lock")).then_some(name)
                })
            });
            if let Some(name) = found {
                break name;
            }
            assert!(Instant::now() < deadline, "headless sway did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut env = base(&dir);
        env.push(("WAYLAND_DISPLAY".into(), display));
        env.push(("XDG_CURRENT_DESKTOP".into(), "sway".into()));
        env.push(("GDK_BACKEND".into(), "wayland".into()));
        Self { dir, sway, env }
    }

    /// Adds or replaces a variable for every later `rn` run (and so for a
    /// daemon it starts).
    pub fn set_env(&mut self, name: &str, value: &str) {
        self.env.retain(|(k, _)| k != name);
        self.env.push((name.into(), value.into()));
    }

    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }

    /// Runs `rn args` to the end: its output, and how long it took.
    pub fn rn(&self, args: &[&str]) -> (String, Duration) {
        let start = Instant::now();
        let out = self.command(RN).args(args).output().unwrap();
        let took = start.elapsed();
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        (text, took)
    }

    /// A command with this session's environment and nothing else.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }

    pub fn mem(&self) -> Mem {
        let (text, _) = self.rn(&["mem"]);
        let field = |name: &str| -> f64 {
            text.split(name)
                .nth(1)
                .and_then(|rest| rest.split([' ', ',', ')']).next())
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("no {name} in `rn mem`: {text}"))
        };
        Mem {
            pss: field("pss "),
            anon: field("anon "),
        }
    }

    /// The rows the window shows: title, subtitle, accessory.
    pub fn rows(&self) -> Vec<[String; 3]> {
        let (text, _) = self.rn(&["rows"]);
        text.lines()
            .map(|line| {
                let mut parts = line.splitn(3, '\t').map(String::from);
                [(); 3].map(|_| parts.next().unwrap_or_default())
            })
            .collect()
    }

    /// The titles shown, once `done` accepts them; panics after 10 s with
    /// what was shown last.
    pub fn wait_titles(&self, what: &str, done: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let titles: Vec<String> = self.rows().into_iter().map(|[t, ..]| t).collect();
            if done(&titles) {
                return titles;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: the window shows {titles:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn path(&self, sub: &str) -> PathBuf {
        self.dir.join(sub)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.command(RN).arg("quit").output();
        let _ = self.sway.kill();
        let _ = self.sway.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Writes an executable script into the session's scripts folder.
pub fn add_script(session: &Session, file: &str, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    let dir = session.path("config").join("rn/scripts");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(file);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn path(dir: &Path, sub: &str) -> String {
    dir.join(sub).to_string_lossy().into_owned()
}

/// The median and the slowest of `times`.
pub fn median_max(mut times: Vec<Duration>) -> (Duration, Duration) {
    times.sort();
    (times[times.len() / 2], times[times.len() - 1])
}
