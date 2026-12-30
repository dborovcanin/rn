//! The planner: reminders and notes on the calendar's days. An item with a
//! time is a reminder, one without a note.

mod parse;

pub use parse::{Draft, parse};
