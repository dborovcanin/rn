//! rn: a small launcher for sway. This is the client and the helper
//! commands; the window is `rn-daemon`, started when needed. Neither this
//! binary nor the library loads GTK, so a key press costs a few
//! milliseconds. The plan is in DESIGN.md.

use rn::{ipc, views};

use std::process::ExitCode;

const USAGE: &str = "usage: rn [toggle [view] | open <view> [query] | mem | quit | daemon]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let request = match args.as_slice() {
        ["daemon"] => return ipc::exec_daemon(),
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
        ["mem"] => ipc::Request::Mem,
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
