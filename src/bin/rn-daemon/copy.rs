//! Serialize transfers so a slow earlier copy cannot overwrite a later one.
//! Only the active transfer reads a history payload into memory.
use async_channel::{Receiver, Sender};
use gtk4::{gio, glib};
use rn::clipboard::{self, Store};

pub enum CopyRequest {
    Text(String),
    Entry(i64),
}

impl CopyRequest {
    fn run(self) -> Result<(), String> {
        match self {
            Self::Text(text) => clipboard::copy("text/plain;charset=utf-8", text.as_bytes()),
            Self::Entry(id) => {
                let store = Store::open_read_only(&rn::dirs::data())
                    .ok_or("cannot open clipboard history")?;
                let (entry, bytes) = store
                    .content(id)
                    .map_err(|e| e.to_string())?
                    .ok_or("clipboard entry no longer exists")?;
                clipboard::copy(&entry.mime, &bytes)
            }
        }
    }
}

pub type Completion = Result<(), String>;
type Job = (CopyRequest, Sender<Completion>);

pub struct Copies(Sender<Job>);

impl Copies {
    pub fn new() -> Self {
        let (send, receive) = async_channel::bounded::<Job>(4);
        glib::spawn_future_local(async move {
            while let Ok((request, done)) = receive.recv().await {
                let result = gio::spawn_blocking(move || request.run())
                    .await
                    .unwrap_or_else(|_| Err("clipboard worker failed".into()));
                if let Err(error) = &result {
                    eprintln!("rn: {error}");
                }
                let _ = done.try_send(result);
            }
        });
        Self(send)
    }

    pub fn submit(&self, request: CopyRequest) -> Receiver<Completion> {
        let (done, result) = async_channel::bounded(1);
        if let Err(error) = self.0.try_send((request, done)) {
            let (_, done) = error.into_inner();
            eprintln!("rn: clipboard busy");
            let _ = done.try_send(Err("clipboard busy".into()));
        }
        result
    }
}
