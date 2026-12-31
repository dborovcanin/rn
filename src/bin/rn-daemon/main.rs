//! rn-daemon: the window, kept between uses, and the socket `rn` talks to.
//! A binary of its own so that `rn`, which runs on every key press and every
//! copy, does not load GTK.

mod actions;
mod app_watch;
mod background;
mod calendar;
mod chat;
mod copy;
mod daemon;
mod details;
mod dialog;
mod favicons;
mod file_preview;
mod footer;
mod icons;
mod item_search;
mod loader;
#[cfg(any(debug_assertions, feature = "diagnostics"))]
mod mem;
mod output;
mod prefault;
mod preview;
mod reminders;
mod rows;
mod search;
mod ui;

fn main() -> std::process::ExitCode {
    daemon::run()
}
