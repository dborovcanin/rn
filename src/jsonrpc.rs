//! JSON-RPC over a child process's stdin and stdout, one message a line, as
//! `codex app-server` speaks it. Requests wait for their answer; the
//! child's notifications go to a callback; its own requests are refused.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// How long a request waits for its answer.
const ANSWER_WAIT: Duration = Duration::from_secs(60);

pub type Answer = Result<Value, String>;

pub struct Client {
    name: String,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    next_id: AtomicU64,
    waiting: Mutex<HashMap<u64, mpsc::Sender<Answer>>>,
}

impl Client {
    /// Starts `command` with `args`. `notification(method, params)` gets
    /// what it announces, and `exited` runs once when it is gone.
    pub fn spawn(
        command: &str,
        args: &[&str],
        notification: impl Fn(&str, &Value) + Send + 'static,
        exited: impl FnOnce() + Send + 'static,
    ) -> Result<Arc<Self>, String> {
        let name = format!("{command} {}", args.join(" "));
        let mut child = Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {name}: {e}"))?;
        let stdout = child.stdout.take().expect("piped");
        let client = Arc::new(Self {
            name,
            stdin: Mutex::new(child.stdin.take()),
            child: Mutex::new(Some(child)),
            next_id: AtomicU64::new(0),
            waiting: Mutex::default(),
        });
        let reader = client.clone();
        std::thread::spawn(move || {
            reader.read(BufReader::new(stdout), notification);
            reader.stdin.lock().unwrap().take();
            reader.waiting.lock().unwrap().clear();
            exited();
        });
        Ok(client)
    }

    pub fn alive(&self) -> bool {
        self.stdin.lock().unwrap().is_some()
    }

    fn write(&self, message: &Value) -> Result<(), String> {
        let mut stdin = self.stdin.lock().unwrap();
        let stdin = stdin
            .as_mut()
            .ok_or_else(|| format!("{} is not running", self.name))?;
        writeln!(stdin, "{message}")
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("{}: {e}", self.name))
    }

    /// Sends a request and waits for its answer.
    pub fn request(&self, method: &str, params: Value) -> Answer {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (send, receive) = mpsc::channel();
        self.waiting.lock().unwrap().insert(id, send);
        self.write(&json!({"id": id, "method": method, "params": params}))?;
        receive
            .recv_timeout(ANSWER_WAIT)
            .map_err(|_| format!("{} did not answer {method}", self.name))?
    }

    pub fn notify(&self, method: &str) -> Result<(), String> {
        self.write(&json!({"method": method}))
    }

    /// Ends the child; requests still waiting fail.
    pub fn kill(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            std::thread::spawn(move || child.wait());
        }
        self.stdin.lock().unwrap().take();
        // Not left to the end of its stdout, which a child of its own may
        // hold open.
        self.waiting.lock().unwrap().clear();
    }

    fn read(&self, stdout: impl BufRead, notification: impl Fn(&str, &Value)) {
        for line in stdout.lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let method = message["method"].as_str().unwrap_or("");
            let id = &message["id"];
            if !id.is_null() && !method.is_empty() {
                // Its request: approvals and the like, never granted here.
                let refusal =
                    json!({"id": id, "error": {"code": -32601, "message": "not allowed"}});
                let _ = self.write(&refusal);
            } else if let Some(id) = id.as_u64() {
                if let Some(waiter) = self.waiting.lock().unwrap().remove(&id) {
                    let answer = match message.get("error") {
                        Some(e) => Err(e["message"].as_str().unwrap_or("error").into()),
                        None => Ok(message["result"].clone()),
                    };
                    let _ = waiter.send(answer);
                }
            } else {
                notification(method, &message["params"]);
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_get_answers_and_errors() {
        let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-codex");
        let (exited, gone) = mpsc::channel();
        let client = Client::spawn(
            fake,
            &["app-server"],
            |_, _| {},
            move || {
                let _ = exited.send(());
            },
        )
        .unwrap();
        assert!(client.request("initialize", json!({})).is_ok());
        let models = client.request("model/list", json!({})).unwrap();
        assert_eq!(models["data"][0]["id"], "gpt-fast");
        let error = client.request("no/such", json!({})).unwrap_err();
        assert!(error.contains("no no/such"), "{error}");
        client.kill();
        gone.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!client.alive());
        assert!(client.request("model/list", json!({})).is_err());
    }
}
