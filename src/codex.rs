//! The Codex backend: the installed `codex app-server`, so the ChatGPT login
//! Codex already has is used as it is. One process while a conversation is
//! in use; each conversation is an ephemeral thread (kept out of Codex's
//! own history), read-only and never asking for approval, since this is a
//! chat.

use crate::ai::{Backend, Event, Message, Model, ModelsJob, Options, Sink, transcript};
use crate::jsonrpc::Client;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a stopped reply's request may still go unanswered before the
/// server is taken for stalled and started again.
const STALLED_AFTER: Duration = Duration::from_secs(2);

/// Codex's own agent prompt is long and about coding; a chat needs little.
const INSTRUCTIONS: &str = "You are a concise, helpful assistant answering in a desktop \
    launcher's chat window. Answer in Markdown. You have no files or tools to work with here.";

#[derive(Default)]
struct State {
    client: Option<Arc<Client>>,
    /// Fences notifications from an older process.
    process: u64,
    /// Invalidates work queued before release, including model lookups.
    session: u64,
    /// The conversation's thread, and how many of its messages it has.
    thread: Option<String>,
    seen: usize,
    /// The reply being written: its turn, once known, and where it goes.
    turn: Option<String>,
    sink: Option<Sink>,
    /// The reply's turn was asked for; until its id comes back, any turn on
    /// the thread that was not stopped is taken for it.
    asked: bool,
    /// The send whose thread or turn is being asked for.
    starting: Option<u64>,
    /// Turns stopped early, whose last events are dropped.
    stopped: Vec<String>,
    /// Counts sends, so a send overtaken by a newer one drops its turn.
    generation: u64,
}

impl State {
    /// Lets go of the process and all it knew; the next use starts another.
    fn forget_process(&mut self) -> Option<Arc<Client>> {
        self.process += 1;
        self.thread = None;
        self.turn = None;
        self.asked = false;
        self.stopped.clear();
        self.seen = 0;
        self.client.take()
    }
}

pub struct Codex {
    command: String,
    state: Arc<Mutex<State>>,
    /// Serializes handshakes while allowing release to kill the client.
    startup: Arc<Mutex<()>>,
    /// One turn is asked for at a time, so a stopped one is known by its id
    /// before the next begins.
    turns: Arc<Mutex<()>>,
}

impl Codex {
    /// `command` is the `codex` executable.
    pub fn new(command: &str) -> Self {
        Self {
            command: command.into(),
            state: Arc::default(),
            startup: Arc::default(),
            turns: Arc::default(),
        }
    }
}

/// The app server, started and greeted when it is not running.
fn client(
    command: &str,
    state: &Arc<Mutex<State>>,
    startup: &Mutex<()>,
    session: u64,
) -> Result<Arc<Client>, String> {
    let _startup = startup.lock().unwrap();
    let mut s = state.lock().unwrap();
    if s.session != session {
        return Err("AI chat closed".into());
    }
    if let Some(client) = s.client.clone().filter(|c| c.alive()) {
        return Ok(client);
    }
    s.process += 1;
    s.thread = None;
    s.stopped.clear();
    let process = s.process;
    let (on_note, on_exit) = (state.clone(), state.clone());
    let client = Client::spawn(
        command,
        &["app-server"],
        move |method, params| {
            let mut s = on_note.lock().unwrap();
            if s.process == process {
                notification(method, params, &mut s);
            }
        },
        move || {
            let mut s = on_exit.lock().unwrap();
            if s.process == process {
                s.thread = None;
                if let Some(sink) = s.sink.take() {
                    sink(Event::Failed("codex app-server exited".into()));
                }
            }
        },
    )?;
    s.client = Some(client.clone());
    drop(s);

    let info = json!({"clientInfo": {"name": "rn", "version": env!("CARGO_PKG_VERSION")}});
    if let Err(error) = client
        .request("initialize", info)
        .and_then(|_| client.notify("initialized"))
    {
        client.kill();
        return Err(error);
    }
    Ok(client)
}

fn notification(method: &str, params: &Value, s: &mut State) {
    let turn = params["turnId"].as_str().or(params["turn"]["id"].as_str());
    if let Some(i) = s.stopped.iter().position(|t| Some(t.as_str()) == turn) {
        if method == "turn/completed" {
            s.stopped.remove(i);
        }
        return;
    }
    let ours = match (&s.turn, turn) {
        (_, None) => false,
        (Some(t), Some(turn)) => t == turn,
        (None, Some(_)) => {
            s.asked && s.thread.is_some() && params["threadId"].as_str() == s.thread.as_deref()
        }
    };
    if !ours {
        return;
    }
    let end = match method {
        "item/agentMessage/delta" => {
            if let (Some(sink), Some(delta)) = (&s.sink, params["delta"].as_str()) {
                sink(Event::Delta(delta.into()));
            }
            return;
        }
        "error" if params["willRetry"] != true => Event::Failed(
            params["error"]["message"]
                .as_str()
                .unwrap_or("error")
                .into(),
        ),
        "turn/completed" if params["turn"]["status"] == "failed" => Event::Failed(
            params["turn"]["error"]["message"]
                .as_str()
                .unwrap_or("the reply failed")
                .into(),
        ),
        "turn/completed" => Event::Done,
        _ => return,
    };
    if let Some(sink) = s.sink.take() {
        sink(end);
    }
    s.turn = None;
    s.asked = false;
    s.seen += 1;
}

/// Tells the server to end a turn, without waiting for it.
fn interrupt(client: Arc<Client>, thread: String, turn: String) {
    std::thread::spawn(move || {
        let _ = client.request(
            "turn/interrupt",
            json!({"threadId": thread, "turnId": turn}),
        );
    });
}

/// Ends `client` unless it soon answers the request of the stopped send
/// `generation`: until then no other turn can be asked for.
fn end_if_stalled(state: Arc<Mutex<State>>, client: Arc<Client>, generation: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(STALLED_AFTER);
        let mut s = state.lock().unwrap();
        let current = s.client.as_ref().is_some_and(|c| Arc::ptr_eq(c, &client));
        if current && s.starting == Some(generation) {
            s.forget_process();
            drop(s);
            client.kill();
        }
    });
}

/// One send: a thread when there is none, then a turn with what the thread
/// has not seen.
fn start_turn(
    client: &Arc<Client>,
    state: &Arc<Mutex<State>>,
    history: &[Message],
    options: &Options,
    generation: u64,
) -> Result<(), String> {
    let known = {
        let s = state.lock().unwrap();
        if s.generation != generation {
            return Ok(());
        }
        s.thread.clone().filter(|_| s.seen + 1 == history.len())
    };
    let (thread, text) = match known {
        Some(thread) => (
            thread,
            history.last().map(|m| m.text.clone()).unwrap_or_default(),
        ),
        None => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
            let params = json!({"ephemeral": true, "sandbox": "read-only", "approvalPolicy": "never",
                                "cwd": home, "baseInstructions": INSTRUCTIONS});
            let started = client.request("thread/start", params)?;
            let thread = started["thread"]["id"]
                .as_str()
                .ok_or("no thread id")?
                .to_string();
            let mut s = state.lock().unwrap();
            if s.generation != generation {
                return Ok(());
            }
            s.thread = Some(thread.clone());
            s.seen = history.len().saturating_sub(1);
            (thread, transcript(history))
        }
    };
    let mut params = json!({"threadId": &thread, "input": [{"type": "text", "text": text}]});
    if let Some(model) = &options.model {
        params["model"] = json!(model);
    }
    if let Some(effort) = &options.effort {
        params["effort"] = json!(effort);
    }
    // Counted before the turn starts: its reply can end, and the next send
    // begin, before the answer to `turn/start` is read.
    {
        let mut s = state.lock().unwrap();
        if s.generation != generation {
            return Ok(());
        }
        s.seen = history.len();
        s.asked = true;
    }
    let started = client.request("turn/start", params).and_then(|started| {
        started["turn"]["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "no turn id".to_string())
    });
    let mut s = state.lock().unwrap();
    match started {
        // A thread without this message starts again from the transcript.
        Err(error) => {
            if s.generation == generation {
                s.thread = None;
                s.asked = false;
            }
            Err(error)
        }
        Ok(turn) => {
            if s.generation != generation {
                // Stopped meanwhile, when there was no id to stop it by. A
                // released process took its turns with it.
                if s.client.as_ref().is_some_and(|c| Arc::ptr_eq(c, client)) {
                    s.stopped.push(turn.clone());
                    drop(s);
                    interrupt(client.clone(), thread, turn);
                }
            } else if s.asked {
                s.asked = false;
                s.turn = Some(turn);
            }
            Ok(())
        }
    }
}

impl Backend for Codex {
    fn send(&mut self, history: Vec<Message>, options: Options, sink: Sink) {
        self.stop();
        let (session, generation) = {
            let mut s = self.state.lock().unwrap();
            s.generation += 1;
            s.sink = Some(sink.clone());
            (s.session, s.generation)
        };
        let (command, state) = (self.command.clone(), self.state.clone());
        let (startup, turns) = (self.startup.clone(), self.turns.clone());
        std::thread::spawn(move || {
            // Before the client: the one a stalled send had is replaced.
            let asking = turns.lock().unwrap();
            let sent = client(&command, &state, &startup, session).and_then(|client| {
                state.lock().unwrap().starting = Some(generation);
                let sent = start_turn(&client, &state, &history, &options, generation);
                state.lock().unwrap().starting = None;
                sent
            });
            drop(asking);
            if let Err(error) = sent {
                let mut s = state.lock().unwrap();
                if s.generation == generation && s.sink.take().is_some() {
                    drop(s);
                    sink(Event::Failed(error));
                }
            }
        });
    }

    fn stop(&mut self) {
        let (client, thread, turn, sink) = {
            let mut s = self.state.lock().unwrap();
            s.generation += 1;
            s.asked = false;
            if let (Some(client), Some(starting)) = (s.client.clone(), s.starting) {
                end_if_stalled(self.state.clone(), client, starting);
            }
            let turn = s.turn.take();
            s.stopped.extend(turn.clone());
            (s.client.clone(), s.thread.clone(), turn, s.sink.take())
        };
        if let Some(sink) = sink {
            sink(Event::Done);
        }
        if let (Some(client), Some(thread), Some(turn)) = (client, thread, turn) {
            interrupt(client, thread, turn);
        }
    }

    fn reset(&mut self) {
        self.stop();
        let mut s = self.state.lock().unwrap();
        s.thread = None;
        s.seen = 0;
    }

    fn models(&self) -> ModelsJob {
        let (command, state) = (self.command.clone(), self.state.clone());
        let startup = self.startup.clone();
        let session = state.lock().unwrap().session;
        Box::new(move || {
            let answer =
                client(&command, &state, &startup, session)?.request("model/list", json!({}))?;
            Ok(parse_models(&answer, &own_defaults()))
        })
    }

    fn release(&mut self) {
        let (client, sink) = {
            let mut s = self.state.lock().unwrap();
            s.session += 1;
            s.generation += 1;
            (s.forget_process(), s.sink.take())
        };
        if let Some(client) = client {
            client.kill();
        }
        if let Some(sink) = sink {
            sink(Event::Done);
        }
    }
}

/// The model and effort in Codex's own config.toml: what it uses when
/// none is given, which its model list does not say.
fn own_defaults() -> (Option<String>, Option<String>) {
    let home = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".codex")));
    let config = home
        .and_then(|h| std::fs::read_to_string(h.join("config.toml")).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .unwrap_or_default();
    let key = |k: &str| config.get(k).and_then(|v| v.as_str()).map(String::from);
    (key("model"), key("model_reasoning_effort"))
}

fn parse_models(answer: &Value, (model, effort): &(Option<String>, Option<String>)) -> Vec<Model> {
    let listed = answer["data"].as_array().cloned().unwrap_or_default();
    let mut models: Vec<Model> = listed
        .iter()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let efforts = m["supportedReasoningEfforts"].as_array();
            Some(Model {
                id: m["id"].as_str()?.into(),
                name: m["displayName"].as_str().or(m["id"].as_str())?.into(),
                efforts: efforts
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["reasoningEffort"].as_str().or(e.as_str()))
                    .map(String::from)
                    .collect(),
                default_effort: m["defaultReasoningEffort"].as_str().map(String::from),
                default: m["isDefault"] == true,
            })
        })
        .collect();
    if let Some(own) = models.iter().position(|m| model.as_ref() == Some(&m.id)) {
        for (i, m) in models.iter_mut().enumerate() {
            m.default = i == own;
        }
        if effort.is_some() {
            models[own].default_effort = effort.clone();
        }
    }
    models
}

impl Drop for Codex {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::Role;
    use std::sync::mpsc;
    use std::time::Instant;

    /// A Codex on tests/fake-codex logging to its own file; the log's path.
    fn fake(name: &str) -> (Codex, std::path::PathBuf) {
        let log = std::env::temp_dir().join(format!("rn-codex-{name}-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        // A wrapper gives each test's fake its own log.
        let script = format!(
            "#!/bin/sh\nFAKE_CODEX_LOG={} exec {}/tests/fake-codex \"$@\"\n",
            log.display(),
            env!("CARGO_MANIFEST_DIR")
        );
        let wrapper = log.with_extension("sh");
        // Written by a child: a file open for writing here could be inherited
        // by what another test starts, and then not be run ("Text file busy").
        let status = std::process::Command::new("sh")
            .args(["-c", "printf %s \"$1\" > \"$0\" && chmod +x \"$0\""])
            .arg(&wrapper)
            .arg(script)
            .status()
            .unwrap();
        assert!(status.success());
        (Codex::new(&wrapper.to_string_lossy()), log)
    }

    /// Sends `history` and collects the reply's events until it ends.
    fn reply(codex: &mut Codex, history: Vec<Message>) -> Vec<Event> {
        let (send, receive) = mpsc::channel();
        codex.send(
            history,
            Options::default(),
            Arc::new(move |e| send.send(e).unwrap()),
        );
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

    fn requests(log: &std::path::Path, method: &str) -> Vec<Value> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|m| m["method"] == method)
            .map(|m| m["params"].clone())
            .collect()
    }

    #[test]
    fn a_conversation_streams_replies_in_one_thread() {
        let (mut codex, log) = fake("chat");
        let first = reply(&mut codex, vec![msg(Role::User, "hello")]);
        assert_eq!(
            first,
            [
                Event::Delta("You said: ".into()),
                Event::Delta("hello".into()),
                Event::Done
            ]
        );
        let history = vec![
            msg(Role::User, "hello"),
            msg(Role::Assistant, "You said: hello"),
            msg(Role::User, "again"),
        ];
        assert_eq!(
            reply(&mut codex, history.clone()).last(),
            Some(&Event::Done)
        );
        assert_eq!(requests(&log, "thread/start").len(), 1, "one thread");
        let turns = requests(&log, "turn/start");
        assert_eq!(turns[1]["input"][0]["text"], "again", "only what is new");
        assert_eq!(requests(&log, "thread/start")[0]["ephemeral"], true);

        // A new conversation: a new thread, given what came before.
        codex.reset();
        reply(&mut codex, history);
        assert_eq!(requests(&log, "thread/start").len(), 2);
        let text = requests(&log, "turn/start")[2]["input"][0]["text"].clone();
        assert!(
            text.as_str()
                .unwrap()
                .contains("Assistant: You said: hello"),
            "{text}"
        );
        let _ = std::fs::remove_file(&log);
    }

    #[test]
    fn stopping_interrupts_and_failures_say_why() {
        let (mut codex, log) = fake("stop");
        let (send, receive) = mpsc::channel();
        codex.send(
            vec![msg(Role::User, "slow")],
            Options::default(),
            Arc::new(move |e| send.send(e).unwrap()),
        );
        let wait = Duration::from_secs(10);
        assert_eq!(
            receive.recv_timeout(wait).unwrap(),
            Event::Delta("You said: ".into())
        );
        codex.stop();
        assert_eq!(receive.recv_timeout(wait).unwrap(), Event::Done);
        let deadline = Instant::now() + wait;
        while requests(&log, "turn/interrupt").is_empty() {
            assert!(Instant::now() < deadline, "no interrupt");
            std::thread::sleep(Duration::from_millis(20));
        }
        let failed = reply(&mut codex, vec![msg(Role::User, "fail")]);
        assert_eq!(failed, [Event::Failed("the model refused".into())]);
        let models = codex.models()().unwrap();
        assert_eq!(models.len(), 1, "hidden ones left out");
        assert_eq!(models[0].efforts, ["low", "medium"]);
        let _ = std::fs::remove_file(&log);
    }

    /// Sends `text` and stops once its reply begins.
    fn stop_early(codex: &mut Codex, text: &str) {
        let (send, receive) = mpsc::channel();
        codex.send(
            vec![msg(Role::User, text)],
            Options::default(),
            Arc::new(move |e| drop(send.send(e))),
        );
        let wait = Duration::from_secs(10);
        let first = receive.recv_timeout(wait).unwrap();
        assert_eq!(first, Event::Delta("You said: ".into()));
        codex.stop();
        assert_eq!(receive.recv_timeout(wait).unwrap(), Event::Done);
    }

    #[test]
    fn a_reply_stopped_before_its_turn_is_known_is_interrupted() {
        let (mut codex, log) = fake("late");
        stop_early(&mut codex, "slow late");
        let deadline = Instant::now() + Duration::from_secs(5);
        while requests(&log, "turn/interrupt").is_empty() {
            assert!(Instant::now() < deadline, "no interrupt");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(requests(&log, "turn/interrupt")[0]["turnId"], "turn1");
        let _ = std::fs::remove_file(&log);
    }

    /// The reply to `history`, whose last message is "hello", is whole.
    fn says_hello(codex: &mut Codex, history: Vec<Message>, case: &str) {
        let whole = [
            Event::Delta("You said: ".into()),
            Event::Delta("hello".into()),
            Event::Done,
        ];
        assert_eq!(reply(codex, history), whole, "{case}");
    }

    #[test]
    fn a_stopped_reply_does_not_end_the_next_one() {
        // The stopped turn ends when the next request is in, before its
        // answer: `turn/start` on the same thread, or, with a history the
        // thread does not have, `thread/start`, the old thread still known.
        for (text, same_thread) in [
            ("held", true),
            ("held late", true),
            ("held", false),
            ("held late", false),
        ] {
            let case = format!("{text}, same thread: {same_thread}");
            let (mut codex, log) = fake(&format!("{}-{same_thread}", text.replace(' ', "-")));
            stop_early(&mut codex, text);
            let mut history = vec![msg(Role::User, "hello")];
            if same_thread {
                history.insert(0, msg(Role::User, text));
            }
            says_hello(&mut codex, history, &case);
            let threads = requests(&log, "thread/start").len();
            assert_eq!(threads, if same_thread { 1 } else { 2 }, "{case}");
            let _ = std::fs::remove_file(&log);
        }
    }

    #[test]
    fn a_reply_after_a_stalled_one_was_stopped_does_not_wait_for_it() {
        for stall in ["turn/start", "thread/start"] {
            let (mut codex, log) = fake(&format!("stall-{}", stall.replace('/', "-")));
            let text = format!("stall {stall}");
            // `thread/start` carries no text: the fake is told by a file.
            if stall == "thread/start" {
                std::fs::write(log.with_extension("stall"), "").unwrap();
            }
            codex.send(
                vec![msg(Role::User, &text)],
                Options::default(),
                Arc::new(|_| {}),
            );
            let deadline = Instant::now() + Duration::from_secs(10);
            while requests(&log, stall).is_empty() {
                assert!(Instant::now() < deadline, "no {stall}");
                std::thread::sleep(Duration::from_millis(20));
            }
            codex.stop();
            says_hello(&mut codex, vec![msg(Role::User, "hello")], stall);
            let _ = std::fs::remove_file(&log);
        }
    }

    #[test]
    fn a_missing_codex_fails_the_reply() {
        let mut codex = Codex::new("/nonexistent/codex");
        let events = reply(&mut codex, vec![msg(Role::User, "hi")]);
        assert!(
            matches!(&events[..], [Event::Failed(e)] if e.contains("cannot start")),
            "{events:?}"
        );
    }

    #[test]
    fn codexs_own_config_says_which_model_is_the_default() {
        let answer = json!({"data": [
            {"id": "a", "displayName": "A", "isDefault": true, "defaultReasoningEffort": "low",
             "supportedReasoningEfforts": [{"reasoningEffort": "low"}]},
            {"id": "b", "displayName": "B", "isDefault": false, "defaultReasoningEffort": "low",
             "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "medium"}]},
        ]});
        let listed = parse_models(&answer, &(None, None));
        assert!(listed[0].default && !listed[1].default);
        let own = parse_models(&answer, &(Some("b".into()), Some("medium".into())));
        assert!(!own[0].default && own[1].default);
        assert_eq!(own[1].default_effort.as_deref(), Some("medium"));
    }
}
