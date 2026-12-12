//! Running scripts. Every run is a session and process group of its own, so
//! a timeout stops the script and whatever it started: SIGTERM to the
//! group, SIGKILL 500 ms later. A failure is told with a notification
//! carrying the last lines of stderr, since nothing else would show it.

use crate::scripts::Script;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// `RN_CLIPBOARD` holds at most this much text.
const CLIPBOARD_MAX: usize = 64 * 1024;
/// Stderr kept for the notification.
const STDERR_KEEP: usize = 4096;
const STDERR_LINES: usize = 5;
/// Between SIGTERM and SIGKILL.
const KILL_AFTER: Duration = Duration::from_millis(500);

/// Why a script runs: `run`, or `select` for a picked row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Run,
    Select,
}

/// What a run is given besides the script.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// Positional arguments.
    pub args: Vec<String>,
    /// `@arg` values, as `RN_ARG_<name>`.
    pub named: Vec<(String, String)>,
    /// What was typed: `RN_QUERY`.
    pub query: String,
    /// Variables the script must not inherit from the daemon.
    pub unset: Vec<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed { code: Option<i32>, stderr: String },
    TimedOut,
    NotStarted(String),
}

/// The command for one run of `script`: its own session, the home
/// directory as working directory, the `RN_*` variables set.
pub fn command(script: &Script, phase: Phase, input: &Input) -> Command {
    let mut command = Command::new(&script.path);
    command.args(&input.args).stdin(Stdio::null());
    if let Some(home) = std::env::var_os("HOME") {
        command.current_dir(home);
    }
    for name in &input.unset {
        command.env_remove(name);
    }
    command
        .env("RN_QUERY", &input.query)
        .env(
            "RN_PHASE",
            match phase {
                Phase::Run => "run",
                Phase::Select => "select",
            },
        )
        .env("RN_CLIPBOARD", clipboard_text());
    for (name, value) in &input.named {
        command.env(format!("RN_ARG_{name}"), value);
    }
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
}

/// The clipboard's text, or "" for anything else or nothing copied.
fn clipboard_text() -> String {
    let Ok(out) = Command::new("wl-paste")
        .args(["--no-newline", "--type", "text/plain"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return String::new();
    };
    if !out.status.success() || out.stdout.len() > CLIPBOARD_MAX {
        return String::new();
    }
    String::from_utf8(out.stdout).unwrap_or_default()
}

/// SIGTERM to the group led by `pid`, SIGKILL after `KILL_AFTER` to what
/// is left of it.
pub fn stop_group(pid: u32) {
    let group = -(pid as i32);
    // SAFETY: kill only sends signals.
    unsafe { libc::kill(group, libc::SIGTERM) };
    std::thread::spawn(move || {
        std::thread::sleep(KILL_AFTER);
        unsafe { libc::kill(group, libc::SIGKILL) };
    });
}

/// Runs `script` in the background with stdout dropped, stopping it after
/// its timeout; a failure is notified. The thread ends with the outcome.
pub fn run_silent(script: Script, input: Input) -> JoinHandle<Outcome> {
    std::thread::spawn(move || {
        let outcome = run_to_end(&script, &input);
        notify_failure(&script, &outcome);
        outcome
    })
}

fn run_to_end(script: &Script, input: &Input) -> Outcome {
    let mut command = command(script, Phase::Run, input);
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Outcome::NotStarted(error.to_string()),
    };
    // Read on its own thread, so a script writing much cannot block on a
    // full pipe; only the last bytes are kept.
    let mut stderr = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = stderr.read(&mut buf) {
            kept.extend_from_slice(&buf[..n]);
            if kept.len() > 2 * STDERR_KEEP {
                kept.drain(..kept.len() - STDERR_KEEP);
            }
        }
        kept
    });
    let deadline = Instant::now() + script.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                stop_group(child.id());
                let _ = child.wait();
                return Outcome::TimedOut;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Outcome::NotStarted(error.to_string()),
        }
    };
    if status.success() {
        return Outcome::Done;
    }
    // A child it left running may hold stderr open: what came so far is
    // enough, and the reader ends with that child.
    std::thread::sleep(Duration::from_millis(50));
    let kept = if reader.is_finished() {
        reader.join().unwrap_or_default()
    } else {
        Vec::new()
    };
    Outcome::Failed {
        code: status.code(),
        stderr: last_lines(&String::from_utf8_lossy(&kept), STDERR_LINES),
    }
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

fn notify_failure(script: &Script, outcome: &Outcome) {
    let (summary, body) = match outcome {
        Outcome::Done => return,
        Outcome::Failed { code, stderr } => (
            match code {
                Some(code) => format!("{} failed with exit code {code}", script.title),
                None => format!("{} was killed", script.title),
            },
            stderr.clone(),
        ),
        Outcome::TimedOut => (
            format!("{} was stopped", script.title),
            format!("It ran longer than {} s.", script.timeout.as_secs()),
        ),
        Outcome::NotStarted(error) => (format!("{} did not start", script.title), error.clone()),
    };
    eprintln!("rn: {summary}: {body}");
    let _ = Command::new("notify-send")
        .args(["--app-name=rn", "--", &summary, &body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// A script with `body`, in a folder of its own.
    fn script(name: &str, header: &str, body: &str) -> (Script, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rn-run-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{header}\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        (Script::parse(name, &path, &text), dir)
    }

    fn done(dir: &Path) {
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_run_gets_its_arguments_and_variables() {
        let (s, dir) = script(
            "args",
            "# @arg place",
            "echo \"$1|$RN_QUERY|$RN_PHASE|$RN_ARG_place\" > \"$(dirname \"$0\")/out\"",
        );
        let input = Input {
            args: vec!["first".into()],
            named: vec![("place".into(), "Belgrade".into())],
            query: "typed".into(),
            unset: Vec::new(),
        };
        assert_eq!(run_to_end(&s, &input), Outcome::Done);
        let out = std::fs::read_to_string(dir.join("out")).unwrap();
        done(&dir);
        assert_eq!(out, "first|typed|run|Belgrade\n");
    }

    #[test]
    fn a_failure_keeps_the_last_lines_of_stderr() {
        let (s, dir) = script(
            "fails",
            "",
            "for i in 1 2 3 4 5 6 7; do echo line $i >&2; done; exit 3",
        );
        let outcome = run_to_end(&s, &Input::default());
        done(&dir);
        assert_eq!(
            outcome,
            Outcome::Failed {
                code: Some(3),
                stderr: "line 3\nline 4\nline 5\nline 6\nline 7".into()
            }
        );
    }

    #[test]
    fn a_timeout_stops_the_whole_group() {
        let (s, dir) = script(
            "slow",
            "# @timeout 1",
            "echo $$ > \"$(dirname \"$0\")/pid\"; sleep 30 & sleep 30",
        );
        let started = Instant::now();
        let outcome = run_to_end(&s, &Input::default());
        assert_eq!(outcome, Outcome::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
        let pid: i32 = std::fs::read_to_string(dir.join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        done(&dir);
        // The background sleep is gone too, after the SIGKILL at the latest.
        std::thread::sleep(KILL_AFTER + Duration::from_millis(200));
        // SAFETY: signal 0 only checks that the group exists.
        assert_eq!(unsafe { libc::kill(-pid, 0) }, -1);
    }
}
