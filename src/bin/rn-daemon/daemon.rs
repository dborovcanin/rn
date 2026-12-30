//! The daemon: the window, kept between uses, and the socket that shows
//! and hides it.

#[cfg(any(debug_assertions, feature = "diagnostics"))]
use crate::mem;
use crate::{background::Background, prefault, reminders::Reminders, ui};
use gtk4::{gio, glib, prelude::*};
use rn::ipc::{self, Request};
use rn::views;
use std::cell::{Cell, RefCell};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static RENDERER_CHOSEN: AtomicBool = AtomicBool::new(false);
const IO_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_CLIENTS: usize = 32;
const ACCEPT_BATCH: usize = 16;

/// Whether the daemon set `GSK_RENDERER` itself, so launched apps get the
/// environment it was started with.
pub fn renderer_was_chosen() -> bool {
    RENDERER_CHOSEN.load(Ordering::Relaxed)
}

// Keep the lock file across restarts. Unlinking it would let a second
// daemon lock a different inode while the first still owns the socket.
fn lock_socket(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    // SAFETY: file owns the descriptor for the duration of flock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}

pub fn run() -> ExitCode {
    let path = ipc::socket_path();
    let lock = match lock_socket(&path) {
        Ok(file) => file,
        Err(error) => {
            if error.kind() == std::io::ErrorKind::WouldBlock {
                eprintln!("rn: the daemon is already running");
            } else {
                eprintln!("rn: cannot lock {}: {error}", path.display());
            }
            return ExitCode::FAILURE;
        }
    };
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
    // Also respect a running daemon from before the lock was introduced.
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
    let open = Rc::downgrade(&launcher);
    let changed = open.clone();
    let reminders = Reminders::start(
        move |day| {
            if let Some(launcher) = open.upgrade() {
                launcher.open_day(day, None);
            }
        },
        move || {
            if let Some(launcher) = changed.upgrade() {
                launcher.planner_changed();
            }
        },
    );
    launcher.set_reminders(reminders.clone());
    let exiting = launcher.clone();
    let main_loop = glib::MainLoop::new(None, false);
    let fd = listener.as_raw_fd();
    let quit = main_loop.clone();
    // The clients that asked the daemon to quit, answered once it has.
    let quitting = Rc::new(RefCell::new(Vec::new()));
    let quitters = quitting.clone();
    let clients = Rc::new(Cell::new(0));
    glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, _| {
        for _ in 0..ACCEPT_BATCH {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            if clients.get() >= MAX_CLIENTS {
                continue;
            }
            let Ok(socket) = gio::Socket::from_fd(stream.into()) else {
                continue;
            };
            let connection = socket.connection_factory_create_connection();
            let (launcher, quit, clients) = (launcher.clone(), quit.clone(), clients.clone());
            let quitters = quitters.clone();
            clients.set(clients.get() + 1);
            glib::spawn_future_local(async move {
                if serve(&launcher, &connection).await {
                    quitters.borrow_mut().push(connection);
                    quit.quit();
                }
                clients.set(clients.get() - 1);
            });
        }
        glib::ControlFlow::Continue
    });
    main_loop.run();
    background.stop();
    exiting.finish_writes();
    let reply = match reminders.close() {
        Ok(()) => "\n".to_string(),
        Err(error) => format!("error: the last changes to the planner are lost: {error}\n"),
    };
    let _ = std::fs::remove_file(&path);
    drop(lock);
    // Only now: a command run after `rn quit` returns must neither reach
    // this daemon nor find its lock held when starting the next one.
    for connection in quitting.take() {
        let _ = connection
            .output_stream()
            .write_all(reply.as_bytes(), gio::Cancellable::NONE);
    }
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

async fn read_request(input: gio::InputStream) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    loop {
        let chunk = input
            .read_bytes_future(16 << 10, glib::Priority::DEFAULT)
            .await
            .map_err(|error| error.to_string())?;
        let end = memchr::memchr(b'\n', &chunk);
        let len = end.map_or(chunk.len(), |i| i + 1);
        if line.len() + len > ipc::MAX_REQUEST_BYTES {
            return Err("request is larger than 16 MiB".into());
        }
        line.extend_from_slice(&chunk[..len]);
        if end.is_some() || chunk.is_empty() {
            return Ok(line);
        }
    }
}

/// Answers one client asynchronously on the main context. A menu waits
/// for the user before its reply starts. True when the client asked the
/// daemon to quit: its reply is left to the end of `run`.
async fn serve(launcher: &Rc<ui::Launcher>, connection: &gio::SocketConnection) -> bool {
    let request = match glib::future_with_timeout(
        IO_TIMEOUT,
        read_request(connection.input_stream()),
    )
    .await
    {
        Ok(Ok(line)) if line.is_empty() => return false,
        Ok(Ok(line)) => serde_json::from_slice::<Request>(&line).map_err(|e| e.to_string()),
        Ok(Err(error)) => Err(error),
        Err(_) => return false,
    };
    if request.as_ref().is_ok_and(opens_window)
        && let Some(idle) = launcher.hidden_for()
    {
        prefault::run(idle);
    }
    let reply = match request {
        Ok(Request::Toggle { view, size }) => with_view(&view, |v| launcher.toggle(v, size)),
        Ok(Request::Open { view, query, size }) => {
            with_view(&view, |v| launcher.open(v, &query, size))
        }
        Ok(Request::Run { script, args, size }) => launcher.run_script(&script, args, size),
        Ok(Request::Quick { menu }) => launcher.toggle_quick(&menu),
        // Answered when the menu closes.
        Ok(Request::Dmenu {
            rows,
            title,
            placeholder,
            preview,
        }) => {
            let (send, receive) = async_channel::bounded(1);
            launcher.dmenu(&rows, &title, &placeholder, preview.map(Into::into), send);
            drop(rows);
            let picked = receive.recv().await.ok().flatten();
            serde_json::to_string(&picked).unwrap_or_default()
        }
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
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
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
        Ok(Request::Rows) => serde_json::to_string(&launcher.rows()).unwrap_or_default(),
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
        Ok(Request::Footer) => launcher.footer().join("\t"),
        Ok(Request::Press { key }) => launcher.press(&key).await,
        Ok(Request::Type { text }) => launcher.type_text(&text),
        Ok(Request::Version) => rn::help::VERSION.into(),
        Ok(Request::Quit) => {
            launcher.release_chat();
            return true;
        }
        Err(error) => format!("error: {error}"),
    };
    let output = connection.output_stream();
    let _ = glib::future_with_timeout(
        IO_TIMEOUT,
        output.write_all_future(format!("{reply}\n"), glib::Priority::DEFAULT),
    )
    .await;
    false
}

fn opens_window(request: &Request) -> bool {
    matches!(
        request,
        Request::Toggle { .. }
            | Request::Open { .. }
            | Request::Run { .. }
            | Request::Quick { .. }
            | Request::Dmenu { .. }
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_ownership_spans_startup_and_cleanup() {
        let path = std::env::temp_dir().join(format!("rn-owner-{}.sock", std::process::id()));
        let owner = lock_socket(&path).unwrap();
        assert_eq!(
            lock_socket(&path).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let listener = UnixListener::bind(&path).unwrap();
        drop(listener);
        std::fs::remove_file(&path).unwrap();
        assert!(lock_socket(&path).is_err());
        drop(owner);
        drop(lock_socket(&path).unwrap());
        std::fs::remove_file(path.with_extension("lock")).unwrap();
    }
}
