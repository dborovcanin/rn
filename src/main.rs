//! rn: a small launcher for sway. This is the client and the helper
//! commands; the window is `rn-daemon`, started when needed. Neither this
//! binary nor the library loads GTK, so a key press costs a few
//! milliseconds. The plan is in DESIGN.md.

use rn::{ipc, views};

use std::process::ExitCode;

const USAGE: &str = "usage: rn [toggle [view] | open <view> [query] | clip [status | pause | resume | toggle] | mem | rows | footer | reload | quit | daemon | index | clip-store]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let request = match args.as_slice() {
        ["daemon"] => return ipc::exec_daemon(),
        ["index"] => return index(),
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
        ["clip"] | ["clip", "status"] => clip(ipc::ClipOp::Status),
        ["clip", "pause"] => clip(ipc::ClipOp::Pause),
        ["clip", "resume"] => clip(ipc::ClipOp::Resume),
        ["clip", "toggle"] => clip(ipc::ClipOp::Toggle),
        ["mem"] => ipc::Request::Mem,
        ["rows"] => ipc::Request::Rows,
        ["footer"] => ipc::Request::Footer,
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
