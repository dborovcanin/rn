//! The Claude backend: the installed Claude Code CLI (`claude -p`), so its
//! own login is used as it is. One process while a conversation is in use,
//! fed questions and read for replies in stream-json; no tools, no MCP
//! servers, none of the user's settings or hooks, nothing saved, since this
//! is a chat. A model or effort is fixed for a process, so a new pick starts
//! another, given the conversation so far.

use crate::ai::{Backend, Event, Message, Model, ModelsJob, Options, Sink, transcript};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

const INSTRUCTIONS: &str = "You are a concise, helpful assistant answering in a desktop \
    launcher's chat window. Answer in Markdown. You have no files or tools to work with here.";

/// The CLI's model aliases, each the newest of its line.
const MODELS: &[(&str, &str)] = &[
    ("opus", "Claude Opus"),
    ("fable", "Claude Fable"),
    ("sonnet", "Claude Sonnet"),
    ("haiku", "Claude Haiku"),
];
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

#[derive(Default)]
struct State {
    /// Shared, so that a write the process does not read holds no lock.
    stdin: Option<Arc<ChildStdin>>,
    child: Option<Child>,
    /// Counts processes, so a killed one's last lines are dropped.
    process: u64,
    generation: u64,
    /// What the process was started with, and how many messages it has.
    options: Options,
    seen: usize,
    sink: Option<Sink>,
}

pub struct Claude {
    command: String,
    state: Arc<Mutex<State>>,
}

impl Claude {
    /// `command` is the `claude` executable.
    pub fn new(command: &str) -> Self {
        Self {
            command: command.into(),
            state: Arc::default(),
        }
    }
}

fn kill(s: &mut State) {
    s.stdin = None;
    s.process += 1;
    if let Some(mut child) = s.child.take() {
        let _ = child.kill();
        std::thread::spawn(move || child.wait());
    }
}

/// Starts a process for `options`; its replies go to whichever sink waits.
fn start(
    command: &str,
    state: &Arc<Mutex<State>>,
    options: &Options,
    generation: u64,
) -> Result<(), String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools=",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--setting-sources=",
    ]
    .map(String::from)
    .into();
    args.push(format!("--system-prompt={INSTRUCTIONS}"));
    if let Some(model) = &options.model {
        args.push(format!("--model={model}"));
    }
    if let Some(effort) = &options.effort {
        args.push(format!("--effort={effort}"));
    }
    // Away from any project, whose CLAUDE.md it would read.
    let dir = crate::dirs::state();
    let _ = std::fs::create_dir_all(&dir);
    let mut s = state.lock().unwrap();
    if s.generation != generation {
        return Ok(());
    }
    let mut child = Command::new(command)
        .args(&args)
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {command}: {e}"))?;
    let stdout = child.stdout.take().expect("piped");
    kill(&mut s);
    s.stdin = child.stdin.take().map(Arc::new);
    s.child = Some(child);
    s.options = options.clone();
    s.seen = 0;
    let process = s.process;
    drop(s);
    let state = state.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let mut s = state.lock().unwrap();
            if s.process != process {
                return;
            }
            if let Some(end) = event(&message, &s.sink) {
                if let Some(sink) = s.sink.take() {
                    sink(end);
                }
                s.seen += 1;
            }
        }
        let mut s = state.lock().unwrap();
        if s.process == process {
            s.stdin = None;
            s.child = None;
            if let Some(sink) = s.sink.take() {
                sink(Event::Failed("claude exited".into()));
            }
        }
    });
    Ok(())
}

/// Passes a line's text on; how the reply ended, when it did.
fn event(message: &Value, sink: &Option<Sink>) -> Option<Event> {
    match message["type"].as_str()? {
        "stream_event" => {
            let event = &message["event"];
            if event["type"] == "content_block_delta"
                && event["delta"]["type"] == "text_delta"
                && let (Some(sink), Some(text)) = (sink, event["delta"]["text"].as_str())
            {
                sink(Event::Delta(text.into()));
            }
            None
        }
        "result" if message["is_error"] == true || message["subtype"] != "success" => {
            let why = message["result"]
                .as_str()
                .or(message["errors"][0].as_str())
                .unwrap_or("the reply failed");
            Some(Event::Failed(why.into()))
        }
        "result" => Some(Event::Done),
        _ => None,
    }
}

fn ask(
    command: &str,
    state: &Arc<Mutex<State>>,
    history: &[Message],
    options: &Options,
    generation: u64,
) -> Result<(), String> {
    let fresh = {
        let s = state.lock().unwrap();
        s.stdin.is_none() || s.options != *options || s.seen + 1 != history.len()
    };
    if fresh {
        start(command, state, options, generation)?;
    }
    let text = match fresh {
        true => transcript(history),
        false => history.last().map(|m| m.text.clone()).unwrap_or_default(),
    };
    let line = json!({"type": "user", "message": {"role": "user", "content": text}});
    let mut s = state.lock().unwrap();
    if s.generation != generation {
        return Ok(());
    }
    if fresh {
        s.seen = history.len().saturating_sub(1);
    }
    s.seen += 1;
    let stdin = s.stdin.clone().ok_or("claude is not running")?;
    // A text longer than the pipe holds waits for the process to read it,
    // and `stop` needs the lock to end one that does not.
    drop(s);
    writeln!(&*stdin, "{line}").map_err(|e| format!("claude: {e}"))
}

impl Backend for Claude {
    fn send(&mut self, history: Vec<Message>, options: Options, sink: Sink) {
        self.stop();
        let generation = {
            let mut s = self.state.lock().unwrap();
            s.sink = Some(sink.clone());
            s.generation
        };
        let (command, state) = (self.command.clone(), self.state.clone());
        std::thread::spawn(move || {
            if let Err(error) = ask(&command, &state, &history, &options, generation) {
                let mut s = state.lock().unwrap();
                if s.generation == generation && s.sink.take().is_some() {
                    drop(s);
                    sink(Event::Failed(error));
                }
            }
        });
    }

    /// The CLI cannot be interrupted in stream-json, so the process goes;
    /// the next question starts another with the conversation so far.
    fn stop(&mut self) {
        let mut s = self.state.lock().unwrap();
        s.generation += 1;
        if let Some(sink) = s.sink.take() {
            kill(&mut s);
            drop(s);
            sink(Event::Done);
        }
    }

    fn reset(&mut self) {
        self.stop();
        kill(&mut self.state.lock().unwrap());
    }

    fn models(&self) -> ModelsJob {
        Box::new(|| Ok(models(&own_defaults())))
    }

    fn release(&mut self) {
        self.reset();
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        self.release();
    }
}

/// The model and effort in Claude Code's own settings.json.
fn own_defaults() -> (Option<String>, Option<String>) {
    let home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".claude")));
    let settings = home
        .and_then(|h| std::fs::read_to_string(h.join("settings.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_default();
    let key = |k: &str| settings[k].as_str().map(String::from);
    (key("model"), key("effortLevel"))
}

fn models((model, effort): &(Option<String>, Option<String>)) -> Vec<Model> {
    let own = model.as_deref().unwrap_or("opus");
    MODELS
        .iter()
        .map(|(id, name)| Model {
            id: (*id).into(),
            name: (*name).into(),
            efforts: EFFORTS.iter().map(|e| (*e).into()).collect(),
            default_effort: Some(effort.clone().unwrap_or_else(|| "high".into())),
            default: *id == own,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::Role;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// A Claude on tests/fake-claude logging to its own file; the log.
    fn fake(name: &str) -> (Claude, std::path::PathBuf) {
        let log = std::env::temp_dir().join(format!("rn-claude-{name}-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let script = format!(
            "#!/bin/sh\nFAKE_CLAUDE_LOG={} exec {}/tests/fake-claude \"$@\"\n",
            log.display(),
            env!("CARGO_MANIFEST_DIR")
        );
        let wrapper = log.with_extension("sh");
        crate::testing::write_script(&wrapper, &script);
        (Claude::new(&wrapper.to_string_lossy()), log)
    }

    fn reply(claude: &mut Claude, history: Vec<Message>, options: Options) -> Vec<Event> {
        let (send, receive) = mpsc::channel();
        claude.send(history, options, Arc::new(move |e| send.send(e).unwrap()));
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Ok(event) = receive.recv_timeout(deadline - Instant::now()) {
            let end = !matches!(event, Event::Delta(_));
            events.push(event);
            if end {
                break;
            }
        }
        events
    }

    fn msg(role: Role, text: &str) -> Message {
        Message {
            role,
            text: text.into(),
        }
    }

    /// The fake's log: each start's arguments and each question.
    fn log(path: &std::path::Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    #[test]
    fn a_conversation_streams_replies_from_one_process() {
        let (mut claude, path) = fake("chat");
        let first = reply(
            &mut claude,
            vec![msg(Role::User, "hello")],
            Options::default(),
        );
        assert_eq!(
            first,
            [
                Event::Delta("You said: ".into()),
                Event::Delta("hello".into()),
                Event::Done
            ]
        );
        let mut history = vec![
            msg(Role::User, "hello"),
            msg(Role::Assistant, "You said: hello"),
            msg(Role::User, "again"),
        ];
        assert_eq!(
            reply(&mut claude, history.clone(), Options::default()).last(),
            Some(&Event::Done)
        );
        let starts = || {
            log(&path)
                .into_iter()
                .filter(|l| l["args"].is_array())
                .count()
        };
        assert_eq!(starts(), 1, "{:?}", log(&path));
        let asked: Vec<Value> = log(&path)
            .into_iter()
            .filter_map(|l| l.get("asked").cloned())
            .collect();
        assert_eq!(asked[1], "again", "only what is new");
        let args = log(&path)[0]["args"].to_string();
        assert!(
            args.contains("--tools=") && args.contains("--setting-sources="),
            "{args}"
        );

        // Another model: another process, told the conversation so far.
        history.push(msg(Role::Assistant, "You said: again"));
        history.push(msg(Role::User, "third"));
        let haiku = Options {
            model: Some("haiku".into()),
            effort: Some("low".into()),
        };
        reply(&mut claude, history, haiku);
        assert_eq!(starts(), 2);
        let last = log(&path)
            .into_iter()
            .rev()
            .find(|l| l["args"].is_array())
            .unwrap();
        assert!(last["args"].to_string().contains("--model=haiku"), "{last}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stopping_ends_the_reply_and_failures_say_why() {
        let (mut claude, path) = fake("stop");
        let (send, receive) = mpsc::channel();
        claude.send(
            vec![msg(Role::User, "slow")],
            Options::default(),
            Arc::new(move |e| send.send(e).unwrap()),
        );
        let wait = Duration::from_secs(10);
        assert_eq!(
            receive.recv_timeout(wait).unwrap(),
            Event::Delta("You said: ".into())
        );
        claude.stop();
        assert_eq!(receive.recv_timeout(wait).unwrap(), Event::Done);
        assert!(
            receive.recv_timeout(Duration::from_millis(200)).is_err(),
            "nothing after"
        );
        let failed = reply(
            &mut claude,
            vec![msg(Role::User, "fail")],
            Options::default(),
        );
        assert_eq!(failed, [Event::Failed("the model refused".into())]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_process_that_does_not_read_can_be_stopped() {
        let path = std::env::temp_dir().join(format!("rn-claude-deaf-{}.sh", std::process::id()));
        crate::testing::write_script(&path, "#!/bin/sh\nexec sleep 5\n");
        let mut claude = Claude::new(&path.to_string_lossy());
        let (send, receive) = mpsc::channel();
        // More than a pipe holds.
        claude.send(
            vec![msg(Role::User, &"x".repeat(200_000))],
            Options::default(),
            Arc::new(move |e| send.send(e).unwrap()),
        );
        std::thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        claude.stop();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?}");
        assert_eq!(receive.try_recv(), Ok(Event::Done));
        assert!(
            receive.recv_timeout(Duration::from_millis(200)).is_err(),
            "nothing after"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_settings_say_which_model_and_effort_come_first() {
        let listed = models(&(None, None));
        assert_eq!(listed.iter().filter(|m| m.default).count(), 1);
        assert!(listed[0].default && listed[0].id == "opus");
        let own = models(&(Some("sonnet".into()), Some("xhigh".into())));
        assert!(
            own.iter()
                .find(|m| m.default)
                .is_some_and(|m| m.id == "sonnet")
        );
        assert_eq!(own[0].default_effort.as_deref(), Some("xhigh"));
    }
}
