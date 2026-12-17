//! Helpers for the unit tests.

use std::path::Path;

/// Writes `text` to `path` as a script that can be run at once. A child
/// writes it: a file open for writing here could be inherited by what
/// another test starts, and then not be run ("Text file busy").
pub fn write_script(path: &Path, text: &str) {
    let status = std::process::Command::new("sh")
        .args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .arg(text)
        .status()
        .unwrap();
    assert!(status.success());
}
