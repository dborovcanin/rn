//! The parts of rn that need no window: applications, the socket protocol,
//! ranking and views. The binary adds the window and the daemon; tests,
//! benchmarks and fuzz targets use these directly.

pub mod ai;
pub mod api;
pub mod apps;
pub mod calc;
pub mod calendar;
pub mod claude;
pub mod clipboard;
pub mod codex;
pub mod complete;
pub mod config;
pub mod dir_size;
pub mod dirs;
pub mod emoji;
pub mod fetch;
pub mod files;
pub mod find;
pub mod frecency;
pub mod help;
pub mod icons;
pub mod index;
pub mod ipc;
pub mod jsonrpc;
pub mod markdown;
pub mod planner;
pub mod process;
pub mod query;
pub mod quick;
pub mod rank;
pub mod scripts;
pub mod shell;
#[cfg(test)]
mod testing;
pub mod theme;
pub mod translate;
pub mod views;
pub mod weather;
pub mod web;
