//! rn: a small launcher for sway. This is the client and the helper
//! commands; the window is `rn-daemon`, started when needed. Neither this
//! binary nor the library loads GTK, so a key press costs a few
//! milliseconds. The plan is in DESIGN.md.

use rn::{ipc, views};

use std::process::ExitCode;

const USAGE: &str = "usage: rn [toggle [view] | open <view> [query] | run <script> [args] | clip [status | pause | resume | toggle] | mem | rows | footer | press <key> | type <text> | reload | check | quit | daemon | index | clip-store]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let request = match args.as_slice() {
        ["daemon"] => return ipc::exec_daemon(),
        ["index"] => return index(),
        ["check"] => return check(),
        ["clip-store"] => {
            return match rn::clipboard::store_from_wl_paste() {
                Ok(true) => {
                    // Only a daemon already running cares.
                    let _ = ipc::send(&ipc::Request::ClipChanged);
                    ExitCode::SUCCESS
                }
                Ok(false) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("rn clip-store: {error}");
                    ExitCode::FAILURE
                }
            };
        }
        [] | ["toggle"] => ipc::Request::Toggle {
            view: views::ROOT.into(),
        },
        ["toggle", view] => ipc::Request::Toggle {
            view: (*view).into(),
        },
        ["open", view, query @ ..] => ipc::Request::Open {
            view: (*view).into(),
            query: query.join(" "),
        },
        ["run", script, args @ ..] => ipc::Request::Run {
            script: (*script).into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        },
        ["clip"] | ["clip", "status"] => clip(ipc::ClipOp::Status),
        ["clip", "pause"] => clip(ipc::ClipOp::Pause),
        ["clip", "resume"] => clip(ipc::ClipOp::Resume),
        ["clip", "toggle"] => clip(ipc::ClipOp::Toggle),
        ["mem"] => ipc::Request::Mem,
        ["rows"] => ipc::Request::Rows,
        ["footer"] => ipc::Request::Footer,
        ["press", key] => ipc::Request::Press { key: (*key).into() },
        ["type", text @ ..] => ipc::Request::Type {
            text: text.join(" "),
        },
        ["reload"] => ipc::Request::Reload,
        ["quit"] => ipc::Request::Quit,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match ipc::send(&request) {
        Ok(reply) if reply.starts_with("error: ") => {
            eprintln!("rn: {}", &reply[7..]);
            ExitCode::FAILURE
        }
        Ok(reply) if matches!(request, ipc::Request::Rows) => {
            let rows: Vec<[String; 3]> = serde_json::from_str(&reply).unwrap_or_default();
            for [title, subtitle, accessory] in rows {
                println!("{title}\t{subtitle}\t{accessory}");
            }
            ExitCode::SUCCESS
        }
        Ok(reply) => {
            if !reply.is_empty() {
                println!("{reply}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("rn: {error}");
            ExitCode::FAILURE
        }
    }
}

fn clip(op: ipc::ClipOp) -> ipc::Request {
    ipc::Request::Clipboard { op }
}

/// `rn index`: rebuilds the file index at idle priority.
fn index() -> ExitCode {
    rn::index::be_idle();
    let config = rn::config::load();
    let start = std::time::Instant::now();
    match rn::index::build(&config.files, &rn::index::path()) {
        Ok(count) => {
            println!("{count} paths in {:.1} s", start.elapsed().as_secs_f64());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("rn index: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `rn check`: the views and scripts with their prefixes, and what is wrong
/// with them; fails when anything is.
fn check() -> ExitCode {
    println!("views");
    for view in views::VIEWS {
        let prefix = view.typed_prefix().unwrap_or_default();
        println!("  {:<12} {prefix:<6} rn toggle {}", view.name, view.name);
    }
    let dir = rn::scripts::dir();
    let scripts = rn::scripts::Scripts::scan(&dir);
    println!("scripts in {}", rn::dirs::tilde(&dir.to_string_lossy()));
    for script in &scripts.list {
        let prefix = script.typed_prefix().unwrap_or_default();
        let mode = format!("{:?}", script.mode).to_lowercase();
        let every = script
            .every
            .map(|d| format!("   every {}", short_duration(d.as_secs())))
            .unwrap_or_default();
        println!(
            "  {:<12} {prefix:<6} {mode:<7} rn run {}{every}",
            script.name, script.name
        );
    }
    if scripts.warnings.is_empty() {
        return ExitCode::SUCCESS;
    }
    println!("warnings");
    for warning in &scripts.warnings {
        println!("  {warning}");
    }
    ExitCode::FAILURE
}

/// `43200` as `12h`: the largest unit that divides it.
fn short_duration(seconds: u64) -> String {
    match seconds {
        s if s % 86400 == 0 => format!("{}d", s / 86400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}
