//! rn: a small launcher for sway. This is the client and the helper
//! commands; the window is `rn-daemon`, started when needed. Neither this
//! binary nor the library loads GTK, so a key press costs a few
//! milliseconds.

use rn::{ipc, views};

use std::process::ExitCode;

const USAGE: &str = "usage: rn [toggle [--size WxH] [view] | api [data-dir] | query [--json] [--limit N] <view> [text] | open [--size WxH] <view> [query] | run [--size WxH] <script> [args] | quick <menu> | dmenu [-p placeholder] [-n title] [--preview] | clip [status | pause | resume | toggle] | press <key> | type <text> | reload | check | quit | daemon | index | clip-store | version | help]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut size = None;
    if let ["toggle" | "open" | "run", "--size", rest @ ..] = args.as_slice() {
        size = rest.first().and_then(|text| ipc::window_size(text));
        if size.is_none() {
            eprintln!("rn: --size takes a width and a height, such as 1200x800");
            return ExitCode::from(2);
        }
        args.drain(1..3);
    }
    let request = match args.as_slice() {
        ["help" | "--help" | "-h"] => {
            let (prefixes, _) = rn::config::load().prefixes();
            return print(&rn::help::text(&rn::help::version(), &prefixes));
        }
        ["version" | "--version" | "-V"] => return print(&rn::help::version()),
        ["daemon"] => return ipc::exec_daemon(),
        ["complete", words @ ..] => return print(&rn::complete::text(words)),
        ["index"] => return index(),
        ["check"] => return check(),
        ["dmenu", options @ ..] => return dmenu(options),
        ["query", rest @ ..] => return query(rest),
        ["api"] => return api(rn::dirs::data()),
        ["api", data] => return api((*data).into()),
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
            size,
        },
        ["toggle", view] => ipc::Request::Toggle {
            view: (*view).into(),
            size,
        },
        ["open", view, query @ ..] => ipc::Request::Open {
            view: (*view).into(),
            query: query.join(" "),
            size,
        },
        ["run", script, args @ ..] => ipc::Request::Run {
            script: (*script).into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            size,
        },
        ["quick", menu] => ipc::Request::Quick {
            menu: (*menu).into(),
        },
        ["clip"] | ["clip", "status"] => clip(ipc::ClipOp::Status),
        ["clip", "pause"] => clip(ipc::ClipOp::Pause),
        ["clip", "resume"] => clip(ipc::ClipOp::Resume),
        ["clip", "toggle"] => clip(ipc::ClipOp::Toggle),
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
        ["mem"] => ipc::Request::Mem,
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
        ["rows"] => ipc::Request::Rows,
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
        ["footer"] => ipc::Request::Footer,
        ["press", key] => ipc::Request::Press { key: (*key).into() },
        ["type", text @ ..] => ipc::Request::Type {
            text: text.join(" "),
        },
        ["reload"] => ipc::Request::Reload,
        ["quit"] => ipc::Request::Quit,
        _ => {
            eprintln!("{USAGE}\n`rn help` explains them");
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            eprintln!("diagnostics: rn [mem | rows | footer]");
            return ExitCode::from(2);
        }
    };
    match ipc::send(&request) {
        Ok(reply) if reply.starts_with("error: ") => {
            eprintln!("rn: {}", &reply[7..]);
            ExitCode::FAILURE
        }
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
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

/// Prints `text`; a reader that stops early, as `head` does, is no error.
fn print(text: &str) -> ExitCode {
    use std::io::Write;
    match std::io::stdout().write_all(text.as_bytes()) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            eprintln!("rn: {error}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

/// `rn query [--json] [--limit N] <view> <text>`: `rn api`'s search for
/// the shell, as `title<TAB>subtitle<TAB>value` rows or JSON lines.
fn query(args: &[&str]) -> ExitCode {
    const USAGE: &str = "usage: rn query [--json] [--limit N] <view> [text]";
    let (mut json, mut limit, mut words) = (false, 20, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--json" => json = true,
            "--limit" => match args.next().and_then(|n| n.parse().ok()) {
                Some(n) => limit = n,
                None => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            },
            word => words.push(word),
        }
    }
    let Some((view, text)) = words.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let config = rn::config::load();
    let items = match rn::query::search(&config, &rn::dirs::data(), view, &text.join(" "), limit) {
        Ok(items) => items,
        Err(error) => {
            eprintln!("rn query: {error}");
            return ExitCode::FAILURE;
        }
    };
    for item in items {
        if json {
            println!("{}", serde_json::to_string(&item).unwrap_or_default());
        } else {
            let clean = |s: &str| s.replace(['\t', '\n'], " ");
            println!(
                "{}\t{}\t{}",
                clean(&item.title),
                clean(&item.subtitle),
                clean(&item.value)
            );
        }
    }
    ExitCode::SUCCESS
}

/// `rn api [data-dir]`: answers requests on stdin until it closes. The
/// directory is for a caller started with another `XDG_DATA_HOME`.
fn api(data: std::path::PathBuf) -> ExitCode {
    // Only a running daemon records; asking does not start one.
    let recording = || {
        ipc::send(&ipc::Request::Clipboard {
            op: ipc::ClipOp::Status,
        })
        .is_ok_and(|state| state == "recording")
    };
    let (stdin, stdout) = (std::io::stdin().lock(), std::io::stdout().lock());
    match rn::api::serve(stdin, stdout, &data, recording) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rn api: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `rn dmenu`: rows from stdin, the picked row's value on stdout; exit 1
/// when the menu closes without a pick. The options are `vicinae dmenu`'s,
/// and `--preview`.
fn dmenu(options: &[&str]) -> ExitCode {
    use std::io::{IsTerminal, Read};
    const USAGE: &str = "usage: <command> | rn dmenu [-p placeholder] [-n title] [--preview]\n\
        example: printf 'one\\ntwo\\n' | rn dmenu -p Pick";
    let (mut title, mut placeholder) = ("Menu".to_string(), String::new());
    let mut preview = None;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let target = match *option {
            "-p" | "--placeholder" => &mut placeholder,
            "-n" | "--navigation-title" => &mut title,
            "--no-quick-look" => continue,
            "--preview" => {
                let dir = std::env::current_dir().unwrap_or_else(|_| "/".into());
                preview = Some(dir.to_string_lossy().into_owned());
                continue;
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        };
        *target = options.next().unwrap_or(&"").to_string();
    }
    // Nothing piped in: reading would wait for typed lines without a word.
    if std::io::stdin().is_terminal() {
        eprintln!("rn dmenu: the menu's lines come from stdin\n{USAGE}");
        return ExitCode::from(2);
    }
    let mut input = Vec::new();
    if let Err(error) = std::io::stdin().read_to_end(&mut input) {
        eprintln!("rn dmenu: {error}");
        return ExitCode::FAILURE;
    }
    let rows = String::from_utf8_lossy(&input)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(DMENU_ROWS)
        .map(String::from)
        .collect();
    let request = ipc::Request::Dmenu {
        rows,
        title,
        placeholder,
        preview,
    };
    match ipc::send(&request) {
        Ok(reply) if reply.starts_with("error: ") => {
            eprintln!("rn: {}", &reply[7..]);
            ExitCode::FAILURE
        }
        Ok(reply) => match serde_json::from_str::<Option<String>>(&reply) {
            Ok(Some(value)) => {
                println!("{value}");
                ExitCode::SUCCESS
            }
            _ => ExitCode::FAILURE,
        },
        Err(error) => {
            eprintln!("rn: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Rows `rn dmenu` takes from stdin; typing finds any of them, and the
/// best `SCRIPT_ROWS` of the daemon's are shown.
const DMENU_ROWS: usize = 100_000;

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

/// `rn check`: the views, web search engines and scripts with their
/// prefixes, and what is wrong with them; fails when anything is.
fn check() -> ExitCode {
    let config = rn::config::load();
    let (view_prefixes, mut warnings) = config.prefixes();
    println!("views");
    for (i, view) in views::VIEWS.iter().enumerate() {
        let prefix = view_prefixes.typed(i).unwrap_or_default();
        println!("  {:<12} {prefix:<6} rn toggle {}", view.name, view.name);
    }
    warnings.append(&mut config.view_warnings());
    warnings.extend(rn::shell::Shell::configured(&config.shell.program).1);
    warnings.append(&mut rn::translate::configured(&config.translate.languages).1);
    let rn::config::Config { web, quick, .. } = config;
    let (prefixes, mut wrong) = rn::web::prefixes(&web, &view_prefixes);
    warnings.append(&mut wrong);
    println!("web search");
    for (prefix, i) in &prefixes {
        let engine = &web.engines[*i];
        println!(
            "  {:<12} {:<6} {}",
            engine.id,
            format!("{prefix}:"),
            engine.url
        );
    }
    let dir = rn::scripts::dir();
    let mut scripts = rn::scripts::Scripts::scan(&dir, &view_prefixes);
    warnings.append(&mut scripts.warnings);
    for script in &scripts.list {
        if let Some((prefix, i)) = prefixes
            .iter()
            .find(|(p, _)| Some(p) == script.prefix.as_ref())
        {
            warnings.push(format!(
                "{}: prefix {prefix}: belongs to the web search {}; the script is not reached by it",
                script.name, web.engines[*i].name
            ));
        }
    }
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
    for script in &scripts.file_actions {
        println!("  {:<12} file action   {}", script.name, script.title);
    }
    check_quick(&quick, &scripts, &mut warnings);
    if warnings.is_empty() {
        return ExitCode::SUCCESS;
    }
    println!("warnings");
    for warning in &warnings {
        println!("  {warning}");
    }
    ExitCode::FAILURE
}

/// The quick action menus for `rn check`; an action for an app or a script
/// that is not there is a warning.
fn check_quick(quick: &toml::Table, scripts: &rn::scripts::Scripts, warnings: &mut Vec<String>) {
    use rn::quick::Target;
    let (menus, mut wrong) = rn::quick::menus(quick);
    warnings.append(&mut wrong);
    if menus.is_empty() {
        return;
    }
    let apps = rn::apps::load();
    println!("quick actions");
    for menu in &menus {
        println!("  {:<19} rn quick {}", menu.name, menu.name);
        for action in &menu.actions {
            let (kind, target, found) = match &action.target {
                Target::App(id) => ("app", id, apps.iter().any(|a| a.id() == id)),
                Target::Script(name) => ("script", name, scripts.get(name).is_some()),
                Target::Command(command) => ("command", command, true),
            };
            let key = action.key.map(|k| k.to_string()).unwrap_or_default();
            println!("    {key:<8} {kind:<8} {target}");
            if !found {
                warnings.push(format!("quick.{}: no {kind} {target}", menu.name));
            }
        }
    }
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
