//! The socket between a client and the daemon: one JSON request line, one
//! reply line of text ("" when there is nothing to say, "error: …" on failure).

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Maximum bytes in a daemon request, including the newline. Allows large
/// dmenu lists while bounding the daemon's receive buffer.
pub const MAX_REQUEST_BYTES: usize = 16 << 20;

/// `send`'s error for a request that does not start the daemon.
pub const NOT_RUNNING: &str = "the daemon is not running";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Show the window on `view`; hide it when it already shows that view.
    /// `size` is its width and full height, as set for the view without.
    Toggle {
        view: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<(i32, i32)>,
    },
    /// Show the window on `view` with `query` typed.
    Open {
        view: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<(i32, i32)>,
    },
    /// Run the script `script` (its name, as `rn check` lists it) with
    /// `args`.
    Run {
        script: String,
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<(i32, i32)>,
    },
    /// Show the quick action menu `menu`; hide it when already shown.
    Quick {
        menu: String,
    },
    /// `rn dmenu`: pick one of `rows`, lines as a list script prints them.
    /// The reply comes once the window closes: the picked row's value as a
    /// JSON string, or `null` when nothing was picked.
    Dmenu {
        rows: Vec<String>,
        title: String,
        placeholder: String,
        /// Shows the file each row's value names beside the list. This is
        /// the client's folder, where relative paths start.
        preview: Option<String>,
    },
    /// The daemon's memory, from its own `/proc/self/smaps_rollup`.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    Mem,
    /// The rows shown, as a JSON array of `[title, subtitle, accessory]`,
    /// the selected one first marked with `*` in its accessory: for tests
    /// and for seeing what a query finds.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    Rows,
    /// The footer as shown: time, status and key hints, tab-separated.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    Footer,
    /// A key pressed in the shown window, by its GDK name (`Return`,
    /// `Down`): for tests and debugging.
    Press {
        key: String,
    },
    /// The field's text replaced as if typed: for tests and debugging.
    Type {
        text: String,
    },
    /// The clipboard history changed: sent by `rn clip-store`, so a shown
    /// history lists the new entry.
    ClipChanged,
    /// Pause or resume the clipboard history, or only ask; the reply is
    /// its state after: "recording", "paused" or "off" (off in the config).
    Clipboard {
        op: ClipOp,
    },
    /// Read the theme and the footer's time format again.
    Reload,
    /// The daemon's version, which an update leaves behind until a restart.
    Version,
    Quit,
}

impl Request {
    fn starts_daemon(&self) -> bool {
        match self {
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            Self::Mem | Self::Rows | Self::Footer => false,
            Self::Quit
            | Self::Version
            | Self::Press { .. }
            | Self::Type { .. }
            | Self::Clipboard { op: ClipOp::Status }
            | Self::ClipChanged => false,
            _ => true,
        }
    }
}

/// `--size`'s width and height: `1200x800`.
pub fn window_size(text: &str) -> Option<(i32, i32)> {
    let (width, height) = text.split_once('x')?;
    let side = |text: &str| text.parse().ok().filter(|n| *n > 0);
    Some((side(width)?, side(height)?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipOp {
    Status,
    Pause,
    Resume,
    Toggle,
}

pub fn socket_path() -> PathBuf {
    crate::dirs::runtime().join("rn.sock")
}

/// Sends `request` to the daemon, starting it first when nothing answers.
pub fn send(request: &Request) -> Result<String, String> {
    let stream = match UnixStream::connect(socket_path()) {
        Ok(stream) => stream,
        Err(_) if !request.starts_daemon() => return Err(NOT_RUNNING.into()),
        Err(_) => {
            start_daemon()?;
            wait_for_daemon()?
        }
    };
    exchange(stream, request)
}

fn exchange(mut stream: UnixStream, request: &Request) -> Result<String, String> {
    // A menu waits for the user.
    let wait = match request {
        Request::Dmenu { .. } => None,
        _ => Some(Duration::from_secs(5)),
    };
    stream.set_read_timeout(wait).ok();
    let mut line = serde_json::to_string(request).map_err(|e| e.to_string())?;
    line.push('\n');
    if line.len() > MAX_REQUEST_BYTES {
        return Err("request is larger than 16 MiB".into());
    }
    stream
        .write_all(line.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| format!("no reply from the daemon: {e}"))?;
    if !reply.ends_with('\n') {
        return Err("no complete reply from the daemon: connection closed".into());
    }
    Ok(reply.trim_end().to_string())
}

/// `rn-daemon`, beside this executable.
fn daemon_exe() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.with_file_name("rn-daemon"))
}

/// `rn daemon`: becomes `rn-daemon` in the foreground, to see its output.
pub fn exec_daemon() -> std::process::ExitCode {
    use std::os::unix::process::CommandExt;
    let error = match daemon_exe() {
        Ok(exe) => Command::new(exe).exec().to_string(),
        Err(error) => error,
    };
    eprintln!("rn: cannot start rn-daemon: {error}");
    std::process::ExitCode::FAILURE
}

/// Starts `rn-daemon` in a session of its own, so it outlives the key
/// binding or terminal that started it.
fn start_daemon() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(daemon_exe()?);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
        .spawn()
        .map(drop)
        .map_err(|e| format!("cannot start the daemon: {e}"))
}

fn wait_for_daemon() -> Result<UnixStream, String> {
    let started = Instant::now();
    loop {
        if let Ok(stream) = UnixStream::connect(socket_path()) {
            return Ok(stream);
        }
        if started.elapsed() > Duration::from_secs(5) {
            return Err("the daemon did not start; run `rn daemon` to see why".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_requests_follow_the_build_configuration() {
        for request in [
            r#"{"cmd":"mem"}"#,
            r#"{"cmd":"rows"}"#,
            r#"{"cmd":"footer"}"#,
        ] {
            assert_eq!(
                serde_json::from_str::<Request>(request).is_ok(),
                cfg!(any(debug_assertions, feature = "diagnostics")),
                "{request}"
            );
        }
    }

    #[test]
    fn a_window_size_is_two_positive_numbers() {
        assert_eq!(window_size("1200x800"), Some((1200, 800)));
        for wrong in [
            "",
            "1200",
            "x800",
            "1200x",
            "0x800",
            "1200x-1",
            "1200x800x2",
        ] {
            assert_eq!(window_size(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_request_without_a_size_is_as_before() {
        let line = r#"{"cmd":"toggle","view":"apps"}"#;
        let request: Request = serde_json::from_str(line).unwrap();
        assert!(matches!(request, Request::Toggle { size: None, .. }));
        assert_eq!(serde_json::to_string(&request).unwrap(), line);
    }

    #[test]
    fn a_connection_closed_before_the_reply_is_an_error() {
        let (client, server) = UnixStream::pair().unwrap();
        let reader = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(server).read_line(&mut line).unwrap();
            assert!(line.ends_with('\n'));
        });
        let reply = exchange(client, &Request::Quit);
        reader.join().unwrap();
        assert_eq!(
            reply.unwrap_err(),
            "no complete reply from the daemon: connection closed"
        );
    }
}
