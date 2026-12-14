//! Serialize transfers so a slow earlier copy cannot overwrite a later one.
//! Only the active transfer reads a history payload into memory.
use async_channel::{Receiver, Sender};
use gtk4::{gio, glib};
use rn::clipboard::{self, Store};
use std::cell::RefCell;
use std::rc::Rc;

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

/// One transfer runs at a time. A request waiting behind it would only be
/// overwritten by a later one, so just the newest waits: no copy is turned
/// away, and the last one asked for is the one the clipboard ends with.
pub struct Copies {
    pending: Rc<RefCell<Option<Job>>>,
    wake: Sender<()>,
}

impl Copies {
    pub fn new() -> Self {
        let pending: Rc<RefCell<Option<Job>>> = Rc::default();
        let (wake, woken) = async_channel::bounded::<()>(1);
        let jobs = pending.clone();
        glib::spawn_future_local(async move {
            while woken.recv().await.is_ok() {
                let next = || jobs.borrow_mut().take();
                while let Some((request, done)) = next() {
                    let result = gio::spawn_blocking(move || request.run())
                        .await
                        .unwrap_or_else(|_| Err("clipboard worker failed".into()));
                    if let Err(error) = &result {
                        eprintln!("rn: {error}");
                    }
                    let _ = done.try_send(result);
                }
            }
        });
        Self { pending, wake }
    }

    pub fn submit(&self, request: CopyRequest) -> Receiver<Completion> {
        let (done, result) = async_channel::bounded(1);
        if let Some((_, replaced)) = self.pending.replace(Some((request, done))) {
            let _ = replaced.try_send(Err("replaced by a later copy".into()));
        }
        // Full means the worker is already due to look.
        let _ = self.wake.try_send(());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_copy_gives_way_to_a_later_one() {
        let copies = Copies::new();
        let first = copies.submit(CopyRequest::Text("first".into()));
        let _second = copies.submit(CopyRequest::Text("second".into()));
        assert_eq!(
            first.try_recv().unwrap(),
            Err("replaced by a later copy".into())
        );
        assert!(copies.pending.borrow().is_some());
    }
}
