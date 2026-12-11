//! rn-daemon: the window, kept between uses, and the socket `rn` talks to.
//! A binary of its own so that `rn`, which runs on every key press and every
//! copy, does not load GTK.

mod daemon;
mod mem;
mod rows;
mod ui;

fn main() -> std::process::ExitCode {
    daemon::run()
}
