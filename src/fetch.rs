//! Web requests through the installed `curl`, so that rn needs no HTTP or
//! TLS library of its own.

use std::io::Write;
use std::process::{Command, Stdio};

const SECONDS: &str = "15";

pub fn get(url: &str) -> Result<String, String> {
    run(url, None)
}

/// Posts `form`, already encoded. It goes in on stdin: it can be long, and
/// arguments show in the process list.
pub fn post(url: &str, form: &str) -> Result<String, String> {
    run(url, Some(form))
}

fn run(url: &str, form: Option<&str>) -> Result<String, String> {
    let mut command = Command::new("curl");
    command.args(["-fsS", "--max-time", SECONDS]);
    if form.is_some() {
        command.args(["--data", "@-"]);
    }
    let mut child = command
        .arg(url)
        .stdin(form.map_or(Stdio::null(), |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if let (Some(form), Some(mut stdin)) = (form, child.stdin.take()) {
        // When curl is gone already, its exit status says why.
        let _ = stdin.write_all(form.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(error.trim().trim_start_matches("curl: ").to_string());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}
