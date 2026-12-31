//! Running scripts. Every run is a session and process group of its own, so
//! a timeout stops the script and whatever it started: SIGTERM to the
//! group, SIGKILL 500 ms later. A failure is told with a notification
//! carrying the last lines of stderr, since nothing else would show it.

use crate::scripts::Script;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// `RN_CLIPBOARD` holds at most this much text.
const CLIPBOARD_MAX: usize = 64 * 1024;
/// How often a wait checks whether it was stopped.
const POLL: Duration = Duration::from_millis(20);
/// Stderr kept for the notification.
const STDERR_KEEP: usize = 4096;
const STDERR_LINES: usize = 5;
/// Between SIGTERM and SIGKILL.
const KILL_AFTER: Duration = Duration::from_millis(500);
/// Stdout sent from one run at most; `Limit` says what happens past it.
pub const OUTPUT_MAX: usize = 1 << 20;
/// How long stdout may stay open after the script ended (a child it left
/// running holds it) before the run counts as ended anyway; stderr too.
const DRAIN_WAIT: Duration = Duration::from_millis(200);

/// Why a script runs: `run`, or `select` for a picked row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Run,
    Select { secondary: bool, terminal: String },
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
    Failed {
        code: Option<i32>,
        stderr: String,
    },
    TimedOut,
    /// By `Running::stop`.
    Stopped,
    NotStarted(String),
}

/// What a streamed run sends, in order: its stdout lines, then once how it
/// ended. `Cut` comes before the end when stdout passed a limit: `at` says
/// which, `stopped` whether that ended the run.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Line(String),
    Cut { at: String, stopped: bool },
    Ended(Outcome),
}

/// A streamed run; `stop` ends it, and whatever it started, early.
#[derive(Debug, Clone)]
pub struct Running {
    stop: Arc<AtomicBool>,
}

impl Running {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// How many stdout lines a streamed run sends, besides `OUTPUT_MAX` bytes.
#[derive(Debug, Clone, Copy)]
pub struct Limit {
    pub lines: usize,
    /// Past a limit the run goes on with its output dropped, instead of
    /// being stopped.
    pub drain: bool,
}

/// How a run is read: where its stdout lines go, and its limits.
struct Sink<'a> {
    send: &'a (dyn Fn(Event) + Send + Sync),
    limit: Limit,
}

/// The command for one run of `script`: its own session, the home
/// directory as working directory, the `RN_*` variables set.
fn command(script: &Script, phase: Phase, input: &Input, clipboard: String) -> Command {
    let mut command = Command::new(&script.path);
    command.args(&input.args).stdin(Stdio::null());
    if let Some(home) = std::env::var_os("HOME") {
        command.current_dir(home);
    }
    for name in &input.unset {
        command.env_remove(name);
    }
    match phase {
        Phase::Run => {
            command.env("RN_PHASE", "run");
        }
        Phase::Select {
            secondary,
            terminal,
        } => {
            command
                .env("RN_PHASE", "select")
                .env("RN_SECONDARY", if secondary { "1" } else { "0" })
                .env("RN_TERMINAL", terminal);
        }
    }
    command
        .env("RN_QUERY", &input.query)
        .env("RN_CLIPBOARD", clipboard);
    if script.file_action
        && let Some(path) = input.args.first()
    {
        command.env("RN_PATH", path);
    }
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
fn clipboard_text(deadline: Option<Instant>, stop: &AtomicBool) -> Result<String, Outcome> {
    let mut paste = Command::new("wl-paste");
    paste.args(["--no-newline", "--type", "text/plain"]);
    printed(paste, deadline, stop)
}

/// The text `command` prints, or "" when it fails or prints more than
/// `CLIPBOARD_MAX`. An error when the run ends first: `wl-paste` waits for
/// the program that copied, which may be slow or hung.
fn printed(
    mut command: Command,
    deadline: Option<Instant>,
    stop: &AtomicBool,
) -> Result<String, Outcome> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return Ok(String::new());
    };
    let stdout = child.stdout.take().expect("piped");
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let read = stdout
            .take(CLIPBOARD_MAX as u64 + 1)
            .read_to_end(&mut text)
            .is_ok_and(|n| n <= CLIPBOARD_MAX);
        let _ = send.send(read.then_some(text));
    });
    let text = loop {
        match receive.recv_timeout(POLL) {
            Ok(text) => break Ok(text),
            Err(_) => {
                if let Some(outcome) = ended(deadline, stop) {
                    break Err(outcome);
                }
            }
        }
    };
    if !matches!(text, Ok(Some(_))) {
        let _ = child.kill();
    }
    let success = child.wait().is_ok_and(|status| status.success());
    Ok(text?
        .filter(|_| success)
        .and_then(|text| String::from_utf8(text).ok())
        .unwrap_or_default())
}

/// How a run ends that was stopped or is past its `deadline`.
fn ended(deadline: Option<Instant>, stop: &AtomicBool) -> Option<Outcome> {
    if stop.load(Ordering::Relaxed) {
        return Some(Outcome::Stopped);
    }
    deadline
        .is_some_and(|d| Instant::now() >= d)
        .then_some(Outcome::TimedOut)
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
pub fn run_silent(script: Script, phase: Phase, input: Input) -> JoinHandle<Outcome> {
    std::thread::spawn(move || run_silent_sync(script, phase, input))
}

/// For callers already on a worker thread.
pub fn run_silent_sync(script: Script, phase: Phase, input: Input) -> Outcome {
    let never = AtomicBool::new(false);
    let outcome = run_to_end(&script, phase, &input, None, Some(script.timeout), &never);
    notify_failure(&script, &outcome);
    outcome
}

/// `run_silent` for a script run on its own (`@every`): a failure is only
/// logged, since being offline would otherwise notify every time.
pub fn run_background(script: Script, input: Input) -> JoinHandle<Outcome> {
    std::thread::spawn(move || {
        let never = AtomicBool::new(false);
        let outcome = run_to_end(
            &script,
            Phase::Run,
            &input,
            None,
            Some(script.timeout),
            &never,
        );
        if outcome != Outcome::Done {
            eprintln!("rn: {} (@every): {outcome:?}", script.name);
        }
        outcome
    })
}

/// Runs `script` in the background, sending each stdout line to `send` as
/// it comes, up to `limit` and `OUTPUT_MAX` bytes, then how it ended. `timeout` stops it, as `Running::stop` does.
pub fn stream(
    script: Script,
    phase: Phase,
    input: Input,
    limit: Limit,
    timeout: Option<Duration>,
    send: impl Fn(Event) + Send + Sync + 'static,
) -> Running {
    let running = Running {
        stop: Arc::default(),
    };
    let stop = running.stop.clone();
    std::thread::spawn(move || {
        let sink = Sink { send: &send, limit };
        let outcome = run_to_end(&script, phase, &input, Some(&sink), timeout, &stop);
        send(Event::Ended(outcome));
    });
    running
}

/// Runs a shell command line detached, in the home directory, without the
/// variables in `unset`; a failure is notified under `title`. It may go on
/// for long and outlive the daemon, as a screen lock does, so it has no
/// timeout and nothing of it is piped here.
pub fn run_command(title: String, line: String, unset: Vec<&'static str>) {
    std::thread::spawn(move || {
        let mut command = Command::new("sh");
        command
            .args(["-c", &line])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(home) = std::env::var_os("HOME") {
            command.current_dir(home);
        }
        for name in unset {
            command.env_remove(name);
        }
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        match command.status().map(|s| s.code()) {
            // None: killed, as closing an app's window may do.
            Ok(Some(0) | None) => {}
            Ok(Some(code)) => notify(&format!("{title} failed with exit code {code}"), &line),
            Err(error) => notify(&format!("{title} did not start"), &error.to_string()),
        }
    });
}

fn run_to_end(
    script: &Script,
    phase: Phase,
    input: &Input,
    sink: Option<&Sink>,
    timeout: Option<Duration>,
    stop: &AtomicBool,
) -> Outcome {
    let deadline = timeout.map(|t| Instant::now() + t);
    let clipboard = match clipboard_text(deadline, stop) {
        Ok(text) => text,
        Err(outcome) => return outcome,
    };
    // Stopped just as the clipboard was read: the script does not start.
    if let Some(outcome) = ended(deadline, stop) {
        return outcome;
    }
    let mut command = command(script, phase, input, clipboard);
    command
        .stdout(if sink.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Outcome::NotStarted(error.to_string()),
    };
    let pid = child.id();
    let stdout = child.stdout.take();
    // Read on its own thread, so a script writing much cannot block on a
    // full pipe; only the last bytes are kept.
    let mut stderr = child.stderr.take().expect("piped");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let tail = captured.clone();
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = stderr.read(&mut buf) {
            let mut kept = tail.lock().unwrap();
            kept.extend_from_slice(&buf[..n]);
            let len = kept.len();
            if len > 2 * STDERR_KEEP {
                kept.drain(..len - STDERR_KEEP);
            }
        }
    });
    let status = std::thread::scope(|scope| {
        let lines = stdout
            .zip(sink)
            .map(|(stdout, sink)| scope.spawn(move || read_lines(stdout, sink, pid)));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => match ended(deadline, stop) {
                    Some(outcome) => break Err(outcome),
                    None => std::thread::sleep(POLL),
                },
                Err(error) => break Err(Outcome::NotStarted(error.to_string())),
            }
        };
        if status.is_err() {
            stop_group(pid);
            let _ = child.wait();
        }
        // Every line is sent before the end, unless something the script
        // left running keeps stdout open: then it is closed below.
        if let Some(lines) = &lines {
            let waited = Instant::now();
            while !lines.is_finished() && waited.elapsed() < DRAIN_WAIT {
                std::thread::sleep(Duration::from_millis(5));
            }
            if !lines.is_finished() {
                stop_group(pid);
            }
        }
        status
    });
    let status = match status {
        Ok(status) => status,
        Err(outcome) => return outcome,
    };
    if status.success() {
        return Outcome::Done;
    }
    // A child can keep stderr open. Snapshot the tail after the deadline
    // even if the reader is still waiting for EOF.
    let waited = Instant::now();
    while !reader.is_finished() && waited.elapsed() < DRAIN_WAIT {
        std::thread::sleep(Duration::from_millis(5));
    }
    let kept = captured.lock().unwrap();
    Outcome::Failed {
        code: status.code(),
        stderr: last_lines(
            &crate::shell::own_words(&script.path, &String::from_utf8_lossy(&kept)),
            STDERR_LINES,
        ),
    }
}

/// Sends `stdout`'s lines to `sink` until it closes or passes a limit,
/// which stops the run or drops the rest.
fn read_lines(stdout: std::process::ChildStdout, sink: &Sink, pid: u32) {
    let mut reader = BufReader::new(stdout);
    let (mut bytes, mut lines) = (0, 0);
    let mut line = Vec::new();
    loop {
        line.clear();
        // One extra byte distinguishes exact-limit EOF from overflow,
        // even if the script never terminates its line.
        let remaining = (OUTPUT_MAX - bytes + 1) as u64;
        match reader.by_ref().take(remaining).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(n) => bytes += n,
        }
        if bytes > OUTPUT_MAX || lines == sink.limit.lines {
            let at = if bytes > OUTPUT_MAX {
                format!("{} MB", OUTPUT_MAX >> 20)
            } else {
                format!("{lines} lines")
            };
            let stopped = !sink.limit.drain;
            (sink.send)(Event::Cut { at, stopped });
            if stopped {
                stop_group(pid);
            } else {
                // Still read, so the run does not block on a full pipe.
                let _ = std::io::copy(&mut reader, &mut std::io::sink());
            }
            return;
        }
        lines += 1;
        let text = String::from_utf8_lossy(&line);
        (sink.send)(Event::Line(text.trim_end_matches(['\n', '\r']).to_string()));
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
        Outcome::Stopped => return,
    };
    notify(&summary, &body);
}

fn notify(summary: &str, body: &str) {
    eprintln!("rn: {summary}: {body}");
    let _ = Command::new("notify-send")
        .arg("--app-name=rn")
        .arg(crate::icons::notify_option())
        .args(["--", summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A script with `body`, in a folder of its own.
    fn script(name: &str, header: &str, body: &str) -> (Script, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rn-run-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let text = format!("#!/bin/sh\n{header}\n{body}\n");
        crate::testing::write_script(&path, &text);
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
        assert_eq!(
            run_to_end(
                &s,
                Phase::Run,
                &input,
                None,
                Some(s.timeout),
                &AtomicBool::new(false)
            ),
            Outcome::Done
        );
        let out = std::fs::read_to_string(dir.join("out")).unwrap();
        done(&dir);
        assert_eq!(out, "first|typed|run|Belgrade\n");
    }

    #[test]
    fn a_slow_clipboard_ends_with_the_run() {
        let sh = |line: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", line]);
            command
        };
        let go = AtomicBool::new(false);
        let soon = || Some(Instant::now() + Duration::from_millis(200));
        assert_eq!(printed(sh("printf 'a b'"), None, &go), Ok("a b".into()));
        assert_eq!(printed(sh("printf a; exit 1"), None, &go), Ok("".into()));
        let most = format!("head -c {CLIPBOARD_MAX} /dev/zero");
        assert_eq!(
            printed(sh(&most), None, &go).map(|t| t.len()),
            Ok(CLIPBOARD_MAX)
        );
        assert_eq!(printed(sh("exec yes"), None, &go), Ok("".into()));

        let started = Instant::now();
        let hung = || sh("exec sleep 10");
        assert_eq!(printed(hung(), soon(), &go), Err(Outcome::TimedOut));
        let stopped = AtomicBool::new(true);
        assert_eq!(printed(hung(), None, &stopped), Err(Outcome::Stopped));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_failure_keeps_the_last_lines_of_stderr() {
        let (s, dir) = script(
            "fails",
            "",
            "for i in 1 2 3 4 5 6 7; do echo line $i >&2; done; exit 3",
        );
        let outcome = run_to_end(
            &s,
            Phase::Run,
            &Input::default(),
            None,
            Some(s.timeout),
            &AtomicBool::new(false),
        );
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
    fn a_failure_keeps_stderr_while_a_child_holds_the_pipe() {
        let (s, dir) = script(
            "held-stderr",
            "",
            "sleep 2 >/dev/null & echo failed >&2; exit 3",
        );
        let all = events(s, 10, false);
        done(&dir);
        assert_eq!(
            all,
            [Event::Ended(Outcome::Failed {
                code: Some(3),
                stderr: "failed".into(),
            })]
        );
    }

    /// Every event of a streamed run of `s`, stopped after its first with
    /// `stop`.
    fn events(s: Script, lines: usize, stop: bool) -> Vec<Event> {
        let drain = false;
        events_within(s, Limit { lines, drain }, stop)
    }

    fn events_within(s: Script, limit: Limit, stop: bool) -> Vec<Event> {
        let (send, receive) = std::sync::mpsc::channel();
        let send = std::sync::Mutex::new(send);
        let running = stream(s, Phase::Run, Input::default(), limit, None, move |e| {
            let _ = send.lock().unwrap().send(e);
        });
        let mut all = Vec::new();
        while let Ok(event) = receive.recv_timeout(Duration::from_secs(5)) {
            let ended = matches!(event, Event::Ended(_));
            all.push(event);
            if ended {
                break;
            }
            if stop {
                running.stop();
            }
        }
        all
    }

    #[test]
    fn a_stream_sends_every_line_then_the_end() {
        let (s, dir) = script("lines", "", "printf 'one\\ntwo\\r\\nthree'; exit 2");
        let all = events(s, 100, false);
        done(&dir);
        assert_eq!(
            all,
            [
                Event::Line("one".into()),
                Event::Line("two".into()),
                Event::Line("three".into()),
                Event::Ended(Outcome::Failed {
                    code: Some(2),
                    stderr: String::new()
                }),
            ]
        );
    }

    #[test]
    fn cuts_an_unterminated_line_before_the_writer_closes() {
        let (s, dir) = script("oversize", "", "head -c 1048577 /dev/zero; sleep 10");
        let all = events(s, 100, false);
        done(&dir);
        assert!(matches!(
            all.as_slice(),
            [Event::Cut { at, stopped: true }, Event::Ended(_)] if at == "1 MB"
        ));
    }

    #[test]
    fn a_stream_stops_at_its_line_limit_and_on_stop() {
        let (s, dir) = script("yes", "", "yes");
        let all = events(s.clone(), 3, false);
        assert_eq!(all.len(), 5, "{all:?}");
        let at = "3 lines".to_string();
        assert_eq!(all[3], Event::Cut { at, stopped: true });
        done(&dir);
        let (s, dir) = script("sleeper", "", "echo up; sleep 30");
        let all = events(s, 100, true);
        done(&dir);
        assert_eq!(
            all,
            [Event::Line("up".into()), Event::Ended(Outcome::Stopped)]
        );
    }

    #[test]
    fn a_drained_run_goes_on_past_its_limits() {
        // More than a pipe holds, so it ends only if the rest is read.
        for (body, lines, at) in [
            ("seq 100000; exit 3", 2, "2 lines"),
            ("head -c 3000000 /dev/zero; exit 3", 2, "1 MB"),
        ] {
            let (s, dir) = script("drained", "", body);
            let all = events_within(s, Limit { lines, drain: true }, false);
            done(&dir);
            let [.., cut, end] = all.as_slice() else {
                panic!("{all:?}")
            };
            let at = at.to_string();
            assert_eq!(*cut, Event::Cut { at, stopped: false });
            assert!(
                matches!(end, Event::Ended(Outcome::Failed { code: Some(3), .. })),
                "{end:?}"
            );
        }
    }

    #[test]
    fn a_timeout_stops_the_whole_group() {
        let (s, dir) = script(
            "slow",
            "# @timeout 1",
            "echo $$ > \"$(dirname \"$0\")/pid\"; sleep 30 & sleep 30",
        );
        let started = Instant::now();
        let outcome = run_to_end(
            &s,
            Phase::Run,
            &Input::default(),
            None,
            Some(s.timeout),
            &AtomicBool::new(false),
        );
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
        assert_eq!(running_in_group(pid), 0);
    }

    /// Processes of group `pgid` still running. Zombies do not count: where
    /// nothing reaps orphans (a container without an init), they stay.
    fn running_in_group(pgid: i32) -> usize {
        std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("stat")).ok())
            .filter(|stat| {
                // After the command's closing parenthesis: state, ppid, pgrp.
                let rest = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
                let fields: Vec<&str> = rest.split_whitespace().collect();
                fields.len() > 2 && fields[0] != "Z" && fields[2] == pgid.to_string()
            })
            .count()
    }
}
