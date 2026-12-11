//! The parts of rn that need no window: applications, the socket protocol
//! and views. The binary adds the window and the daemon; tests, benchmarks
//! and fuzz targets use these directly.

pub mod apps;
pub mod ipc;
pub mod views;
