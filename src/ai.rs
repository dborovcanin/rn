//! AI chat: a conversation sent to a backend, the reply streamed back as it
//! is written. The window shows it; the backends (`codex`, and HTTP ones)
//! only turn messages into a stream of text. DESIGN.md, AI.

use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    pub role: Role,
    pub text: String,
}

/// What a reply sends, in order: pieces of its text, then once how it
/// ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Delta(String),
    Done,
    Failed(String),
}

/// Where a reply's events go; called from the backend's own threads.
pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// Which model answers, and how hard it thinks; `None` is the backend's
/// own default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// A model a backend offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    /// "GPT-6.2-Sol".
    pub name: String,
    /// Reasoning efforts it takes, mildest first; empty when it has none.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// The one used when none is picked.
    pub default: bool,
}

pub trait Backend: Send {
    /// Sends `history`, which ends with the new user message; the reply goes
    /// to `sink`. Returns at once: the work is done on other threads. A reply
    /// still being written is stopped first.
    fn send(&mut self, history: Vec<Message>, options: Options, sink: Sink);
    /// Stops the reply being written; its sink gets `Done`.
    fn stop(&mut self);
    /// The next `send` starts a new conversation.
    fn reset(&mut self);
    /// The models to pick from; may block on the network or a process.
    fn models(&mut self) -> Result<Vec<Model>, String>;
    /// Lets go of what it holds between uses (a process, a connection).
    fn release(&mut self) {}
}

/// The backend `[ai]` names as its default, or why there is none.
pub fn backend(config: &crate::config::Ai) -> Result<Box<dyn Backend>, String> {
    let named = config
        .backends
        .get(&config.default)
        .ok_or_else(|| format!("[ai] default = {:?} names no backend", config.default))?;
    match named.kind.as_str() {
        "codex" => Ok(Box::new(crate::codex::Codex::new(
            named.command.as_deref().unwrap_or("codex"),
        ))),
        other => Err(format!(
            "[ai.backends.{}] type = {other:?} is not one rn has",
            config.default
        )),
    }
}

/// What a backend is told when nothing is picked: the config's choice.
pub fn default_options(config: &crate::config::Ai) -> Options {
    let named = config.backends.get(&config.default);
    Options {
        model: named.and_then(|b| b.model.clone()),
        effort: named.and_then(|b| b.effort.clone()),
    }
}

/// `history` as one text, for a backend that starts over with a conversation
/// it has not seen: the earlier messages, then the new one.
pub fn transcript(history: &[Message]) -> String {
    let Some((last, earlier)) = history.split_last() else {
        return String::new();
    };
    if earlier.is_empty() {
        return last.text.clone();
    }
    let mut text = String::from("The conversation so far:\n\n");
    for message in earlier {
        let who = match message.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
        };
        text.push_str(&format!("{who}: {}\n\n", message.text));
    }
    text.push_str(&format!("Now the user says:\n\n{}", last.text));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_backend_comes_from_the_config() {
        let mut config = crate::config::Ai::default();
        assert!(backend(&config).is_ok());
        config.default = "nothing".into();
        assert!(backend(&config).err().unwrap().contains("names no backend"));
        config.default = "codex".into();
        config.backends.get_mut("codex").unwrap().kind = "telepathy".into();
        assert!(backend(&config).err().unwrap().contains("telepathy"));
    }

    #[test]
    fn a_transcript_carries_the_earlier_messages() {
        let user = |t: &str| Message {
            role: Role::User,
            text: t.into(),
        };
        assert_eq!(transcript(&[user("hi")]), "hi");
        let history = [
            user("hi"),
            Message {
                role: Role::Assistant,
                text: "hello".into(),
            },
            user("and?"),
        ];
        let text = transcript(&history);
        assert!(text.contains("User: hi\n\nAssistant: hello\n\n"), "{text}");
        assert!(text.ends_with("Now the user says:\n\nand?"), "{text}");
    }
}
