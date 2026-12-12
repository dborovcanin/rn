//! The daemon: the window, kept between uses, and the socket that shows
//! and hides it.

use crate::{background::Background, mem, ui};
use gtk4::glib;
use rn::ipc::{self, Request};
use rn::views;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static RENDERER_CHOSEN: AtomicBool = AtomicBool::new(false);

/// Whether the daemon set `GSK_RENDERER` itself, so launched apps get the
/// environment it was started with.
pub fn renderer_was_chosen() -> bool {
    RENDERER_CHOSEN.load(Ordering::Relaxed)
}

pub fn run() -> ExitCode {
    choose_renderer();
    // GLib's worker threads (icon loading) each get a malloc arena of their
    // own, several MB apiece, kept after the thread is gone. One arena
    // shared by all is enough for a launcher.
    // SAFETY: no other thread exists yet.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    if let Err(error) = gtk4::init() {
        eprintln!("rn: cannot start GTK: {error}");
        return ExitCode::FAILURE;
    }
    let path = ipc::socket_path();
    if UnixStream::connect(&path).is_ok() {
        eprintln!("rn: the daemon is already running");
        return ExitCode::FAILURE;
    }
    // Nothing answers: a socket file left by a daemon that crashed.
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("rn: cannot listen on {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    listener.set_nonblocking(true).ok();

    let launcher = ui::Launcher::new();
    let config = rn::config::load();
    let reload = Rc::downgrade(&launcher);
    let background = Background::start(&config, move || {
        if let Some(launcher) = reload.upgrade() {
            launcher.index_changed();
        }
    });
    launcher.set_background(background.clone());
    let main_loop = glib::MainLoop::new(None, false);
    let fd = listener.as_raw_fd();
    let quit = main_loop.clone();
    glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, _| {
        while let Ok((stream, _)) = listener.accept() {
            serve(&launcher, stream, &quit);
        }
        glib::ControlFlow::Continue
    });
    main_loop.run();
    background.stop();
    let _ = std::fs::remove_file(&path);
    ExitCode::SUCCESS
}

/// Cairo: the list is small and draws fast enough in software, and both GPU
/// renderers load Mesa, which maps libLLVM (RADV links it too): about 60 MB
/// more for Vulkan, 90 MB for OpenGL, measured. An exported `GSK_RENDERER` wins.
fn choose_renderer() {
    if std::env::var_os("GSK_RENDERER").is_some() {
        return;
    }
    // SAFETY: no other thread exists yet.
    unsafe { std::env::set_var("GSK_RENDERER", "cairo") };
    RENDERER_CHOSEN.store(true, Ordering::Relaxed);
}

/// Answers one client: its request line, then one reply line.
fn serve(launcher: &Rc<ui::Launcher>, mut stream: UnixStream, main_loop: &glib::MainLoop) {
    stream.set_nonblocking(false).ok();
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok();
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let reply = match serde_json::from_str::<Request>(&line) {
        Ok(Request::Toggle { view }) => with_view(&view, |v| launcher.toggle(v)),
        Ok(Request::Open { view, query }) => with_view(&view, |v| launcher.open(v, &query)),
        Ok(Request::Run { script, args }) => launcher.run_script(&script, args),
        // Answered when the menu closes.
        Ok(Request::Dmenu {
            rows,
            title,
            placeholder,
        }) => return launcher.dmenu(&rows, &title, &placeholder, stream),
        Ok(Request::Mem) => {
            format!("{}, {}", mem::report(), launcher.size())
        }
        Ok(Request::Clipboard { op }) => launcher.clip(op),
        Ok(Request::ClipChanged) => {
            launcher.clip_changed();
            String::new()
        }
        Ok(Request::Reload) => {
            launcher.reload();
            String::new()
        }
        Ok(Request::Rows) => serde_json::to_string(&launcher.rows()).unwrap_or_default(),
        Ok(Request::Footer) => launcher.footer().join("\t"),
        Ok(Request::Press { key }) => launcher.press(&key),
        Ok(Request::Type { text }) => launcher.type_text(&text),
        Ok(Request::Quit) => {
            main_loop.quit();
            String::new()
        }
        Err(error) => format!("error: {error}"),
    };
    let _ = stream.write_all(format!("{reply}\n").as_bytes());
}

fn with_view(name: &str, show: impl FnOnce(usize)) -> String {
    match views::index(name) {
        Some(view) => {
            show(view);
            String::new()
        }
        None => {
            let names: Vec<&str> = views::VIEWS.iter().map(|v| v.name).collect();
            format!("error: no view {name}; the views are {}", names.join(", "))
        }
    }
}
