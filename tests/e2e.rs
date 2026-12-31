//! What the views find, end to end: the real daemon in a headless sway (see
//! `common`), files indexed from the session's own home, clipboard history
//! from its own clipboard. Skipped where sway is not installed.

#![cfg(any(debug_assertions, feature = "diagnostics"))]

mod common;

use common::{Session, add_script};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::time::Duration;

#[test]
fn a_partial_daemon_request_does_not_delay_another_client() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "apps"]);
    let path = session.path("runtime/rn.sock");
    let mut partial = UnixStream::connect(&path).unwrap();
    partial.write_all(br#"{"cmd":"foot"#).unwrap();

    let mut next = UnixStream::connect(&path).unwrap();
    next.set_read_timeout(Some(Duration::from_millis(750)))
        .unwrap();
    next.write_all(b"{\"cmd\":\"mem\"}\n").unwrap();
    let mut reply = String::new();
    BufReader::new(next).read_line(&mut reply).unwrap();
    assert!(reply.starts_with("pss "), "{reply:?}");

    partial.write_all(b"er\"}\n").unwrap();
    partial
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    reply.clear();
    BufReader::new(partial).read_line(&mut reply).unwrap();
    assert!(reply.ends_with('\n'));
    assert!(reply.contains('\t'), "{reply:?}");
}

#[test]
fn a_second_daemon_leaves_the_first_alone() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "root", "2+3"]);
    let shown = session.wait_titles("the result", |t| t.len() == 1);
    let (told, _) = session.rn(&["daemon"]);
    assert_eq!(told, "rn: the daemon is already running\n");
    session.wait_titles("the same rows", |t| t == shown);
}

#[test]
fn help_and_version_tell_the_running_daemon_without_starting_one() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let version = env!("CARGO_PKG_VERSION");
    for command in ["version", "--version", "help", "--help"] {
        let (text, _) = session.rn(&[command]);
        let stopped = format!("rn {version}\ndaemon not running\n");
        assert!(text.starts_with(&stopped), "{command}: {text}");
    }
    assert!(!session.path("runtime/rn.sock").exists());
    session.rn(&["toggle"]);
    let (text, _) = session.rn(&["version"]);
    assert_eq!(text, format!("rn {version}\ndaemon {version}, running\n"));
}

/// Writes `files` under the session's home and starts the daemon, which
/// indexes them; returns once the index exists.
fn session_with_files(files: &[&str]) -> Option<Session> {
    let session = Session::try_start()?;
    for file in files {
        let path = session.path("home").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    Some(session)
}

/// The selected row's actions with their keys: `Copy path Ctrl+C`.
fn actions(session: &Session) -> Vec<String> {
    session.rn(&["press", "alt+Return"]);
    let rows = session.rows();
    session.rn(&["press", "Escape"]);
    rows.iter()
        .map(|[title, _, keys]| format!("{title} {}", keys.trim_start_matches('*')))
        .map(|row| row.trim_end().into())
        .collect()
}

fn wait_for_index(session: &Session) {
    let index = session.path("cache").join("rn/files.idx");
    for _ in 0..200 {
        if index.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no index at {}", index.display());
}

/// Sets `file`'s modified time to `stamp` (as `touch -d` reads it).
fn touch(session: &Session, file: &str, stamp: &str) {
    let status = std::process::Command::new("touch")
        .arg("-d")
        .arg(stamp)
        .arg(session.path("home").join(file))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn files_view_finds_indexed_files_newest_edit_first() {
    let Some(session) = session_with_files(&[
        "new/report.md",
        "old/report.md",
        "docs/notes.txt",
        ".git/report",
    ]) else {
        return;
    };
    touch(&session, "old/report.md", "2019-01-01");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "files", "report"]);
    let titles = session.wait_titles("files for report", |t| t.len() >= 2);
    assert_eq!(titles, ["report.md", "report.md"], "and nothing from .git");
    let subtitles: Vec<String> = session.rows().into_iter().map(|[_, s, _]| s).collect();
    assert_eq!(
        subtitles,
        ["~/new", "~/old"],
        "same match: the newer edit first"
    );

    session.rn(&["open", "files", "notes"]);
    session.wait_titles("files for notes", |t| t == ["notes.txt"]);
}

#[test]
fn empty_files_lists_recent_picks_after_clearing_a_query() {
    let Some(session) = session_with_files(&["work/report.md", "other.txt"]) else {
        return;
    };
    let mut uses = rn::frecency::Frecency::open(&session.path("data/rn"));
    let now = rn::clipboard::now();
    for (name, age) in [("work", 20), ("work", 10), ("work/report.md", 1)] {
        let path = session.path("home").join(name);
        uses.record(&format!("file:{}", path.display()), now - age);
    }
    drop(uses);
    session.rn(&["open", "files", ""]);
    session.wait_titles("recent picks", |t| t == ["report.md", "work"]);
    wait_for_index(&session);
    session.rn(&["type", "other"]);
    session.wait_titles("typed query", |t| t == ["other.txt"]);
    session.rn(&["type", ""]);
    session.wait_titles("recent picks again", |t| t == ["report.md", "work"]);
}

#[test]
fn reopening_the_same_root_query_lifts_the_picked_folder() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_xdg_open(&mut session);
    for dir in ["Projects/rn", "Projects/RN", "cache/-home-u-Projects-rn"] {
        std::fs::create_dir_all(session.path("home").join(dir)).unwrap();
    }
    session.rn(&["toggle"]);
    wait_for_index(&session);
    let query = ["open", "root", "projects rn"];
    session.rn(&query);
    let titles = session.wait_titles("project folders", |t| t.len() >= 3);
    assert!(
        titles[..2].contains(&"rn".to_string()) && titles[..2].contains(&"RN".to_string()),
        "{titles:?}"
    );
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    session.rn(&query);
    session.wait_titles("picked folder first", |t| t.first() == Some(&titles[1]));
}

#[test]
fn reopening_the_same_query_searches_an_index_rebuilt_meanwhile() {
    let Some(session) = session_with_files(&["zqxold.md"]) else {
        return;
    };
    session.rn(&["toggle"]);
    wait_for_index(&session);
    let home = session.path("home");
    let mut name = "zqxold.md";
    for (view, next) in [("files", "zqxnew.md"), ("root", "zqxlast.md")] {
        session.rn(&["open", view, "zqx"]);
        session.wait_titles(view, |t| t == [name]);
        session.rn(&["press", "Escape"]);
        std::fs::rename(home.join(name), home.join(next)).unwrap();
        session.rn(&["index"]);
        session.rn(&["open", view, "zqx"]);
        session.wait_titles("the new index", |t| t == [next]);
        name = next;
    }
}

#[test]
fn files_picked_often_rank_first() {
    let Some(session) = session_with_files(&["new/report.md", "old/report.md"]) else {
        return;
    };
    touch(&session, "old/report.md", "2019-01-01");
    let old = session.path("home").join("old/report.md");
    let mut uses = rn::frecency::Frecency::open(&session.path("data").join("rn"));
    for _ in 0..10 {
        uses.record(&format!("file:{}", old.display()), rn::clipboard::now());
    }
    drop(uses);
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "files", "report"]);
    session.wait_titles("files for report", |t| t.len() == 2);
    let subtitles: Vec<String> = session.rows().into_iter().map(|[_, s, _]| s).collect();
    assert_eq!(
        subtitles,
        ["~/old", "~/new"],
        "used ten times today beats a fresh edit"
    );
}

#[test]
fn shift_return_opens_a_terminal_in_the_folder() {
    use std::os::unix::fs::PermissionsExt;
    let Some(session) = session_with_files(&["zqxdir/zqxnote.md"]) else {
        return;
    };
    // A terminal that writes where it started and what it was given.
    let home = session.path("home");
    let term = home.join("term");
    std::fs::write(&term, "#!/bin/sh\necho \"$PWD $*\" > \"$HOME/started\"\n").unwrap();
    std::fs::set_permissions(&term, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!("[files]\nterminal = \"{} --hold\"\n", term.display()),
    )
    .unwrap();
    session.rn(&["toggle"]);
    wait_for_index(&session);
    let dir = home.join("zqxdir");

    session.rn(&["open", "files", "zqxdir"]);
    session.wait_titles("the folder", |t| t.first().is_some_and(|t| t == "zqxdir"));
    let shown = actions(&session);
    assert_eq!(shown[..2], ["Open ↵", "Open terminal Shift+↵"]);
    session.rn(&["press", "shift+Return"]);
    assert_eq!(
        wait_file(&session, "started"),
        format!("{} --hold\n", dir.display())
    );
    std::fs::remove_file(home.join("started")).unwrap();

    // A file: its folder, and Ctrl+Return still opens the folder.
    session.rn(&["open", "files", "zqxnote"]);
    session.wait_titles("the file", |t| t.first().is_some_and(|t| t == "zqxnote.md"));
    let shown = actions(&session);
    let folder = "Open containing folder Ctrl+↵";
    assert_eq!(shown[..3], ["Open ↵", folder, "Open terminal Shift+↵"]);
    session.rn(&["press", "shift+Return"]);
    assert_eq!(
        wait_file(&session, "started"),
        format!("{} --hold\n", dir.display())
    );
    std::fs::remove_file(home.join("started")).unwrap();
    session.rn(&["open", "root", "! printf '%s' 'two words'"]);
    session.rn(&["press", "shift+Return"]);
    assert_eq!(
        wait_file(&session, "started"),
        format!(
            "{} --hold -e bash -i -c -- printf '%s' 'two words'\n",
            home.display()
        )
    );
}

#[test]
fn ctrl_c_copies_the_selected_file_or_folder_path() {
    let Some(session) = session_with_files(&["copyfolder/copynote.md"]) else {
        return;
    };
    session.rn(&["open", "root", "copyfolder"]);
    wait_for_index(&session);
    for (view, query, title, path) in [
        ("root", "copyfolder", "copyfolder", "home/copyfolder"),
        (
            "files",
            "copynote",
            "copynote.md",
            "home/copyfolder/copynote.md",
        ),
    ] {
        session.rn(&["open", view, query]);
        session.wait_titles(title, |t| t.first().is_some_and(|t| t == title));
        assert!(actions(&session).contains(&"Copy path Ctrl+C".into()));
        // In the panel as well as without it.
        if view == "files" {
            session.rn(&["press", "alt+Return"]);
        }
        assert!(session.rn(&["press", "ctrl+c"]).0.is_empty());

        let output = session
            .command("wl-paste")
            .arg("--no-newline")
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(
            output.stdout,
            session.path(path).as_os_str().as_encoded_bytes()
        );
    }
}

#[test]
fn ctrl_w_deletes_the_word_before_the_cursor() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "calc", "2+3 *10"]);
    session.wait_titles("calc for 2+3 *10", |t| t == ["32"]);
    session.rn(&["press", "ctrl+w"]);
    session.wait_titles("calc for 2+3", |t| t == ["5"]);
    // The spaces before the cursor go with the word before them.
    session.rn(&["press", "ctrl+w"]);
    session.wait_titles("calc for nothing", |t| t.is_empty());
}

#[test]
fn root_lists_files_after_the_first_apps() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqx"]);
    session.wait_titles("root for zqx", |t| t.iter().any(|t| t == "zqxreport.md"));
    // One letter does not search files.
    session.rn(&["open", "root", "z"]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !session
            .wait_titles("root for z", |_| true)
            .contains(&"zqxreport.md".into())
    );
}

#[test]
fn apps_follow_installs_edits_and_removals_without_restarting() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "apps", "Zqxwatch"]);
    let vendor = session.path("data/applications/vendor");
    std::fs::create_dir_all(&vendor).unwrap();
    let entry = vendor.join("demo.desktop");
    let install = |name: &str| {
        std::fs::write(
            &entry,
            format!("[Desktop Entry]\nType=Application\nName=Zqxwatch {name}\nExec=true\n"),
        )
        .unwrap();
    };
    install("Original");
    session.wait_titles("first nested install", |t| t == ["Zqxwatch Original"]);
    install("Edited");
    session.wait_titles("edited entry", |t| t == ["Zqxwatch Edited"]);
    session.rn(&["open", "root", "Zqxwatch"]);
    session.wait_titles("root sees app", |t| t == ["Zqxwatch Edited"]);
    std::fs::remove_dir_all(&vendor).unwrap();
    session.wait_titles("removed app", |t| t.is_empty());
    std::fs::create_dir_all(&vendor).unwrap();
    install("Reinstalled");
    session.wait_titles("recreated directory", |t| t == ["Zqxwatch Reinstalled"]);

    // Remove it while the same query is cached and hidden.
    session.rn(&["open", "apps", "Zqxwatch"]);
    session.wait_titles("apps before hiding", |t| t == ["Zqxwatch Reinstalled"]);
    session.rn(&["press", "Escape"]);
    std::fs::remove_file(&entry).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    session.rn(&["open", "apps", "Zqxwatch"]);
    session.wait_titles("removed while hidden", |t| t.is_empty());
}

#[test]
fn an_app_rescan_waits_for_the_actions_menu_to_close() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&apps).unwrap();
    let install = |id: &str, name: &str| {
        std::fs::write(
            apps.join(format!("{id}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName=Zqxmenu {name}\nExec=true\n"),
        )
        .unwrap();
    };
    install("b", "B");
    session.rn(&["open", "apps", "Zqxmenu"]);
    session.wait_titles("one app", |t| t == ["Zqxmenu B"]);
    session.rn(&["press", "alt+Return"]);
    let menu = session.wait_titles("its actions", |t| t[0] == "Open");
    install("a", "A");
    // Past the rescan's 500 ms: the menu is still open.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(session.wait_titles("still its actions", |_| true), menu);
    session.rn(&["press", "Escape"]);
    session.wait_titles("both apps", |t| t == ["Zqxmenu A", "Zqxmenu B"]);
    assert!(session.rows()[1][2].starts_with('*'), "B stays selected");
}

#[test]
fn reload_rechecks_try_exec_and_updates_quick_actions() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&apps).unwrap();
    let program = session.path("home/tool");
    std::fs::write(
        apps.join("zqx-tool.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Zqx Tool\nTryExec={}\nExec=true\n",
            program.display()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(session.path("config/rn")).unwrap();
    std::fs::write(
        session.path("config/rn/config.toml"),
        "[[quick.toolbox]]\napp = \"zqx-tool\"\nkey = \"x\"\n",
    )
    .unwrap();
    session.rn(&["quick", "toolbox"]);
    session.wait_titles("missing program", |t| t == ["zqx-tool"]);
    // The executable lives outside the watched application directories.
    std::os::unix::fs::symlink("/bin/true", &program).unwrap();
    session.rn(&["reload"]);
    session.wait_titles("available action", |t| t == ["Zqx Tool"]);
    assert_eq!(session.rows()[0][2], "*x");
    std::fs::remove_file(program).unwrap();
    session.rn(&["reload"]);
    session.wait_titles("unavailable again", |t| t == ["zqx-tool"]);
    assert_eq!(session.rows()[0][2], "*");
}

#[test]
fn app_rescan_keeps_the_selected_desktop_id() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&apps).unwrap();
    let install = |id: &str, name: &str| {
        std::fs::write(apps.join(format!("{id}.desktop")), format!(
            "[Desktop Entry]\nType=Application\nName=Zqxpick {name}\nExec=sh -c \"echo {id} > picked\"\n"
        )).unwrap();
    };
    install("first", "B");
    install("chosen", "C");
    session.rn(&["open", "root", "Zqxpick"]);
    session.wait_titles("before install", |t| t == ["Zqxpick B", "Zqxpick C"]);
    session.rn(&["press", "Down"]);
    install("new", "A");
    install("chosen", "D");
    session.wait_titles("after install", |t| {
        t == ["Zqxpick A", "Zqxpick B", "Zqxpick D"]
    });
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "picked").trim(), "chosen");
}

#[test]
fn query_root_places_files_before_apps_that_only_match_keywords() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    let apps = session.path("data").join("applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("rn-test-keywords.desktop"),
        "[Desktop Entry]\nType=Application\nName=Keyword Match\nExec=true\nKeywords=zqx;\n",
    )
    .unwrap();
    std::fs::write(
        apps.join("rn-test-name.desktop"),
        "[Desktop Entry]\nType=Application\nName=Zqx App\nExec=true\n",
    )
    .unwrap();
    session.rn(&["toggle"]);
    wait_for_index(&session);
    let (items, _) = session.rn(&["query", "root", "zqx"]);
    let names: Vec<_> = items
        .lines()
        .filter_map(|line| line.split('\t').next())
        .collect();
    assert_eq!(names, ["Zqx App", "zqxreport.md", "Keyword Match"]);
}

#[test]
fn actions_do_not_stay_on_a_file_of_the_last_query() {
    let Some(session) = session_with_files(&["zqxone.md", "zqxtwo.md", "wvktwo.md"]) else {
        return;
    };
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "files", "zqx"]);
    session.wait_titles("zqx", |t| t.len() == 2);
    // The old rows stay until the new files arrive, and one moved to is
    // acted on as shown: its actions close once they do.
    session.rn(&["open", "files", "wvktwo"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "alt+Return"]);
    std::thread::sleep(Duration::from_millis(500));
    // Of the row, or of its actions when the files came before the keys.
    session.rn(&["press", "ctrl+c"]);
    assert!(pasted(&session).ends_with("/wvktwo.md"));
}

#[test]
fn clipboard_and_bash_actions_run_from_the_panel() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    session.rn(&["toggle"]);
    std::thread::sleep(Duration::from_millis(300));
    for text in [&b"first"[..], b"second"] {
        copy(&session, &[], text);
        session.rn(&["open", "clipboard"]);
        session.wait_titles("history", |t| t.iter().any(|t| t.as_bytes() == text));
    }
    session.rn(&["type", "fir"]);
    session.wait_titles("search", |t| t == ["first"]);
    assert!(session.rn(&["footer"]).0.contains("\t1 of 2 items\t"));
    session.rn(&["press", "alt+Return"]);
    session.rn(&["press", "ctrl+p"]);
    assert_eq!(actions(&session)[1], "Unpin Ctrl+P");
    session.rn(&["press", "alt+Return"]);
    session.rn(&["press", "Delete"]);
    session.wait_titles("deleted", |t| t.is_empty());
    // Nothing is selected: recording can still be paused.
    assert_eq!(actions(&session), ["Pause recording Ctrl+Shift+P"]);
    session.rn(&["press", "alt+Return"]);
    session.rn(&["press", "Return"]);
    assert!(session.rn(&["footer"]).0.contains("paused"));

    let silent = "! printf done > \"$HOME/ran\"";
    session.rn(&["open", "root", silent]);
    assert_eq!(
        actions(&session),
        ["Run ↵", "Run silently Ctrl+↵", "Run in terminal Shift+↵"]
    );
    session.rn(&["press", "alt+Return"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "ran"), "done");
}

/// A connection that holds the write lock of `name`, until it is dropped.
fn lock_database(session: &Session, name: &str) -> rusqlite::Connection {
    let path = session.path("data").join("rn").join(name);
    let lock = rusqlite::Connection::open(path).unwrap();
    lock.busy_timeout(Duration::from_secs(5)).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    lock
}

/// Well below the 2 s and 5 s the daemon waits for a locked database.
const RESPONSIVE: Duration = Duration::from_secs(1);

#[test]
fn a_locked_clipboard_history_does_not_hold_up_the_window() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    session.rn(&["toggle"]);
    std::thread::sleep(Duration::from_millis(300));
    for text in [&b"first"[..], b"second", b"third"] {
        copy(&session, &[], text);
        session.rn(&["open", "clipboard"]);
        session.wait_titles("history", |t| t.iter().any(|t| t.as_bytes() == text));
    }
    let listed = || -> Vec<String> { session.rows().into_iter().map(|[t, ..]| t).collect() };
    let stored = || -> Vec<String> {
        let history = rn::clipboard::History::open(&session.path("data").join("rn"));
        let mut ranker = rn::rank::Ranker::default();
        let found = history.search(&mut ranker, "", 9, rn::clipboard::now());
        found.map(|entry| entry.preview.clone()).collect()
    };
    assert_eq!(listed(), ["third", "second", "first"]);

    let lock = lock_database(&session, "clipboard.db");
    let start = std::time::Instant::now();
    session.rn(&["press", "Delete"]);
    // The next key acts on the next entry.
    session.rn(&["press", "Down"]);
    session.rn(&["press", "ctrl+p"]);
    assert_eq!(listed(), ["first", "second"]);
    // Read again while neither is stored.
    session.rn(&["toggle", "clipboard"]);
    session.rn(&["open", "clipboard"]);
    assert_eq!(listed(), ["first", "second"]);
    assert!(start.elapsed() < RESPONSIVE, "{:?}", start.elapsed());
    assert_eq!(stored(), ["third", "second", "first"]);
    drop(lock);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while stored() != ["first", "second"] {
        assert!(std::time::Instant::now() < deadline, "{:?}", stored());
        std::thread::sleep(Duration::from_millis(20));
    }

    // One that cannot be stored is listed again.
    let lock = lock_database(&session, "clipboard.db");
    session.rn(&["press", "Delete"]);
    assert_eq!(listed().len(), 1);
    session.wait_titles("the entry not deleted", |t| t == ["first", "second"]);
    let footer = session.rn(&["footer"]).0;
    assert!(footer.contains("could not be stored"), "{footer}");
    drop(lock);
}

#[test]
fn a_locked_use_table_does_not_hold_up_the_window() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    let uses = || {
        rn::frecency::Frecency::open_read_only(&session.path("data").join("rn"))
            .get("view:files")
            .map_or(0, |used| used.count)
    };
    let lock = lock_database(&session, "frecency.db");
    let start = std::time::Instant::now();
    for view in ["files", "root", "files", "root", "files"] {
        session.rn(&["open", view]);
    }
    assert!(start.elapsed() < RESPONSIVE, "{:?}", start.elapsed());
    assert_eq!(uses(), 0);
    drop(lock);
    // What is left is stored before the daemon exits.
    session.rn(&["quit"]);
    assert_eq!(uses(), 3);
}

#[test]
fn root_lists_files_below_every_app() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    for i in 0..8 {
        install_app(&session, &format!("app{i}"), &format!("Zqx {i}"));
    }
    std::fs::write(
        session.path("data/applications/keywords.desktop"),
        "[Desktop Entry]\nType=Application\nName=Other\nExec=true\nKeywords=zqx;\n",
    )
    .unwrap();
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqx"]);
    let titles = session.wait_titles("root for zqx", |t| t.len() == 10);
    assert_eq!(titles[8..], ["Other", "zqxreport.md"]);
}

#[test]
fn typing_in_root_changes_the_list_once_a_key() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqx"]);
    session.wait_titles("root for zqx", |t| t.iter().any(|t| t == "zqxreport.md"));
    // The next letter, typed in the shown list: the file row stays until the
    // new one replaces it, never dropping out in between.
    session.rn(&["open", "root", "zqxr"]);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(400) {
        let titles = session.wait_titles("root for zqxr", |_| true);
        assert!(
            titles.iter().any(|t| t == "zqxreport.md"),
            "the file dropped out: {titles:?}"
        );
    }
}

#[test]
fn a_search_shows_how_many_results_it_found() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    for i in 0..60 {
        install_app(&session, &format!("many{i}"), &format!("Wvk {i}"));
    }
    install_app(&session, "alpha", "Zqx Alpha");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    let shows = |count: &str| {
        let footer = session.rn(&["footer"]).0;
        footer.split('\t').nth(1).unwrap_or_default().trim() == count
    };
    assert!(shows(""), "nothing is searched for yet");
    session.rn(&["open", "root", "zqx"]);
    session.wait_titles("root for zqx", |t| t == ["Zqx Alpha", "zqxreport.md"]);
    // Root has the numbers in its headings.
    wait_headings(&session, "Results (1) | Files (1)");
    assert!(shows(""));
    session.rn(&["type", "zqxnothing"]);
    session.wait_titles("root for nothing", |t| t.is_empty());
    assert!(shows("No results"));
    session.rn(&["type", "wvk"]);
    wait_headings(&session, "Results (60)");
    // More match than are listed.
    session.rn(&["open", "apps", "wvk"]);
    session.wait_titles("apps for wvk", |t| t.len() == 50);
    assert!(shows("60 results"));
    session.rn(&["open", "apps"]);
    session.wait_titles("every app", |t| t.len() > 60);
    assert!(shows(""));
    session.rn(&["open", "apps", "zqxnothing"]);
    assert!(shows("No results"));
    session.rn(&["open", "root", "! ls"]);
    assert!(shows(""), "a command is not a search");
    session.rn(&["open", "root", ""]);
    assert!(shows(""));
}

#[test]
fn files_past_those_listed_are_counted() {
    let names: Vec<String> = (0..450).map(|i| format!("many/zqxfile{i}.md")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let Some(session) = session_with_files(&names) else {
        return;
    };
    install_app(&session, "alpha", "Zqx File App");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqxfile"]);
    session.wait_titles("root for zqxfile", |t| t.len() == 102);
    // Every file, past the 100 listed and the 400 ranked.
    wait_headings(&session, "Results (1) | Files (450)");
}

/// The headings in the list become `headings`.
fn wait_headings(session: &Session, headings: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mem = session.rn(&["mem"]).0;
        let shown = mem.lines().find_map(|l| l.split_once("headings "));
        if shown.is_some_and(|(_, shown)| shown.trim() == headings) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{headings}: {mem}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the session's clipboard holds.
fn pasted(session: &Session) -> String {
    let mut paste = session.command("wl-paste");
    let output = paste.arg("--no-newline").output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The number of results in the footer reaches `count`.
fn wait_count(session: &Session, count: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let footer = session.rn(&["footer"]).0;
        if footer.contains(&format!("\t{count} results\t")) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{count}: {footer}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_count_stopped_by_hiding_goes_on_when_shown() {
    let names: Vec<String> = (0..4100).map(|i| format!("many/zqxfile{i}.md")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let Some(session) = session_with_files(&names) else {
        return;
    };
    // An index that takes a while to count: more files that match by their
    // folder alone.
    let mut index = String::new();
    for name in names {
        index.push_str(&format!("{}\n", session.path("home").join(name).display()));
    }
    for i in 0..60_000 {
        index.push_str(&format!("/gone/zqxfile/some/folder/of/it/{i}\n"));
    }
    std::fs::create_dir_all(session.path("cache").join("rn")).unwrap();
    std::fs::write(session.path("cache").join("rn/files.idx"), index).unwrap();
    session.rn(&["toggle", "files"]);
    session.rn(&["open", "files", "zqxfile"]);
    session.wait_titles("files for zqxfile", |t| t.len() == 1001);
    session.rn(&["toggle", "files"]);
    session.rn(&["open", "files", "zqxfile"]);
    wait_count(&session, "64100");
}

#[test]
fn files_picked_before_can_all_be_listed() {
    let Some(session) = session_with_files(&["zqxfile0.md"]) else {
        return;
    };
    // Too many for root, and none of them indexed.
    let outside = session.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(session.path("data").join("rn")).unwrap();
    let mut used = rn::frecency::Frecency::open(&session.path("data").join("rn"));
    for i in 1..130 {
        let path = outside.join(format!("zqxfile{i}.md"));
        std::fs::write(&path, "x").unwrap();
        used.record(&format!("file:{}", path.display()), rn::clipboard::now());
    }
    drop(used);
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqxfile"]);
    session.wait_titles("root for zqxfile", |t| {
        t.len() == 101 && t[100] == "More files"
    });
    wait_headings(&session, "Files (130)");
    session.rn(&["open", "files", "zqxfile"]);
    session.wait_titles("files for zqxfile", |t| t.len() == 130);
    wait_count(&session, "130");
}

#[test]
fn a_live_script_gets_the_row_of_the_query_typed() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "find",
        r#"#!/bin/sh
# @prefix fi
# @mode live
if [ "$1" = select ]; then echo "$2 for $RN_QUERY" > "$HOME/found"; exit; fi
[ -n "$1" ] && [ "$1" != none ] && echo "value-$1"
"#,
    );
    let found = || {
        let text = wait_file(&session, "found");
        std::fs::remove_file(session.path("home/found")).unwrap();
        text
    };
    session.rn(&["run", "find"]);
    session.rn(&["type", "apple"]);
    session.wait_titles("apple", |t| t == ["value-apple"]);
    // The rows of the last query are still listed.
    session.rn(&["type", "banana"]);
    session.rn(&["press", "Return"]);
    assert_eq!(found(), "value-banana for banana\n");

    // Nor is root's row picked when the view opened only now.
    session.rn(&["open", "root", "fi"]);
    session.rn(&["type", "fi:cherry"]);
    session.rn(&["press", "Return"]);
    assert_eq!(found(), "value-cherry for cherry\n");

    // A key for a query without rows is not kept for the next one.
    session.rn(&["run", "find"]);
    session.rn(&["type", "apple"]);
    session.wait_titles("apple", |t| t == ["value-apple"]);
    session.rn(&["type", "none"]);
    session.rn(&["press", "Return"]);
    session.wait_titles("none", |t| t.is_empty());
    session.rn(&["type", "apple"]);
    session.wait_titles("apple again", |t| t == ["value-apple"]);
    assert!(!session.path("home/found").exists());
}

#[test]
fn the_actions_are_those_of_the_file_typed() {
    let Some(session) = session_with_files(&["zqxone.md", "wvktwo.md"]) else {
        return;
    };
    session.rn(&["toggle"]);
    wait_for_index(&session);
    for view in ["files", "root"] {
        session.rn(&["open", view, "zqxone"]);
        session.wait_titles("the first file", |t| t == ["zqxone.md"]);
        session.rn(&["open", view, "wvktwo"]);
        session.rn(&["press", "alt+Return"]);
        session.wait_titles("the actions", |t| t.iter().any(|t| t == "Copy path"));
        session.rn(&["press", "ctrl+c"]);
        let copied = pasted(&session);
        assert!(copied.ends_with("/wvktwo.md"), "{view}: {copied}");
    }
}

/// Installs an app whose launch writes `id` to `~/picked`.
fn install_app(session: &Session, id: &str, name: &str) {
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join(format!("{id}.desktop")),
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec=sh -c \"echo {id} > picked\"\n"
        ),
    )
    .unwrap();
}

#[test]
fn typing_in_root_changes_apps_at_once_and_keeps_the_files() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    install_app(&session, "alpha", "Zqx Alpha");
    install_app(&session, "report", "Zqx Report");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqx"]);
    session.wait_titles("root for zqx", |t| {
        t == ["Zqx Alpha", "Zqx Report", "zqxreport.md"]
    });
    // Neither the files' debounce nor their search is waited for.
    session.rn(&["open", "root", "zqxr"]);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(400) {
        let titles = session.wait_titles("root for zqxr", |_| true);
        assert_eq!(titles, ["Zqx Report", "zqxreport.md"]);
    }
}

#[test]
fn return_right_after_typing_launches_the_app_typed() {
    let Some(session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    install_app(&session, "alpha", "Zqx Alpha");
    install_app(&session, "report", "Zqx Report");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqx"]);
    session.wait_titles("root for zqx", |t| {
        t == ["Zqx Alpha", "Zqx Report", "zqxreport.md"]
    });
    session.rn(&["open", "root", "zqxr"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "picked").trim(), "report");
}

#[test]
fn return_right_after_typing_opens_the_file_typed_not_the_last_app() {
    let Some(mut session) = session_with_files(&["projects/zqxreport.md"]) else {
        return;
    };
    fake_xdg_open(&mut session);
    install_app(&session, "alpha", "Zqx Alpha");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    session.rn(&["open", "root", "zqx"]);
    session.wait_titles("root for zqx", |t| t == ["Zqx Alpha", "zqxreport.md"]);
    // No app matches: the first row is known once the files arrive.
    session.rn(&["open", "root", "zqxrep"]);
    session.rn(&["press", "Return"]);
    let opened = wait_file(&session, "opened");
    assert!(opened.trim().ends_with("projects/zqxreport.md"), "{opened}");
    assert!(!session.path("home/picked").exists());
}

#[test]
fn keys_right_after_typing_act_on_the_file_typed_not_the_last_one() {
    let Some(mut session) = session_with_files(&["zqxone.md", "docs/wvktwo.md"]) else {
        return;
    };
    fake_xdg_open(&mut session);
    session.rn(&["toggle"]);
    wait_for_index(&session);
    // `rn type` empties the field first, and the list with it. `rn open`
    // goes from one query to the next, as a key does.
    let last_then = |key: &str| {
        session.rn(&["open", "files", "zqxone"]);
        session.wait_titles("the last query", |t| t == ["zqxone.md"]);
        session.rn(&["open", "files", "wvktwo"]);
        session.rn(&["press", key]);
    };
    let opened = |by: &str| {
        let path = wait_file(&session, "opened");
        std::fs::remove_file(session.path("home/opened")).unwrap();
        assert!(path.trim().ends_with(by), "{path}");
    };
    last_then("Return");
    opened("docs/wvktwo.md");
    last_then("ctrl+Return");
    opened("docs");

    last_then("ctrl+c");
    let path = session.path("home/docs/wvktwo.md");
    let mut copied = String::new();
    for _ in 0..100 {
        let out = session.command("wl-paste").arg("-n").output().unwrap();
        copied = String::from_utf8(out.stdout).unwrap();
        if !copied.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(copied, path.to_string_lossy());

    // Nothing matches: the key is dropped, not kept for a later query.
    session.rn(&["open", "files", "zqxnone"]);
    session.rn(&["press", "Return"]);
    session.wait_titles("no match", |t| t.is_empty());
    session.rn(&["open", "files", "zqxone"]);
    session.wait_titles("a later query", |t| t == ["zqxone.md"]);
    assert!(!session.path("home/opened").exists());
}

/// Copies `input` with wl-copy; false when wl-copy refused the arguments.
fn copy(session: &Session, args: &[&str], input: &[u8]) -> bool {
    use std::io::Write;
    let mut child = session
        .command("wl-copy")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("clipboard tests need wl-clipboard");
    // One that refuses its arguments may exit before reading: a broken pipe.
    let written = child.stdin.take().unwrap().write_all(input).is_ok();
    // wl-copy forks to serve the paste and its first process ends.
    child.wait().unwrap().success() && written
}

#[test]
fn clipboard_history_records_copies_newest_first() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    session.rn(&["toggle"]);
    // The watcher starts with the daemon; give it a moment to connect.
    std::thread::sleep(Duration::from_millis(300));
    copy(&session, &[], b"first entry");
    session.rn(&["open", "clipboard"]);
    session.wait_titles("history", |t| t == ["first entry"]);

    // Each copy waits to be recorded: the watcher reads what the clipboard
    // holds when it runs, so a copy right after another could replace it.
    // A shown history lists each copy as it is recorded.
    copy(&session, &[], b"second entry");
    session.wait_titles("second", |t| t == ["second entry", "first entry"]);
    // wl-copy before 2.3 has no --sensitive; it then copies nothing.
    if copy(&session, &["--sensitive"], b"hunter2") {
        std::thread::sleep(Duration::from_millis(300));
    }
    copy(&session, &["--type", "image/png"], &png(30, 20));
    session.wait_titles("image", |t| t.len() >= 3 && t[0] == "Image 30×20");
    // Copied again: back on top, not twice, and no password.
    copy(&session, &[], b"first entry");
    session.wait_titles("history", |t| {
        t == ["first entry", "Image 30×20", "second entry"]
    });

    session.rn(&["open", "clipboard", "second"]);
    session.wait_titles("history for second", |t| t == ["second entry"]);

    // Copied while another view shows, without hiding the window.
    session.rn(&["open", "apps"]);
    copy(&session, &[], b"third entry");
    let mut stored = String::new();
    for _ in 0..100 {
        stored = session.rn(&["query", "clipboard", "third"]).0;
        if stored.contains("third entry") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(stored.contains("third entry"), "{stored}");
    session.rn(&["open", "clipboard"]);
    session.wait_titles("back in the history", |t| t[0] == "third entry");
}

#[test]
fn clipboard_favicons_follow_the_viewport_while_the_provider_is_slow() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    let Some(mut session) = Session::try_start() else {
        return;
    };
    fs::create_dir_all(session.path("config/rn")).unwrap();
    fs::write(
        session.path("config/rn/config.toml"),
        "[clipboard]\nenabled = false\nfavicons = true\n[weather]\nenabled = false\n",
    )
    .unwrap();
    fs::write(session.path("icon.png"), png(32, 32)).unwrap();
    let curl = session.path("curl");
    fs::write(
        &curl,
        r#"#!/bin/bash
printf '%s\n' "${!#}" >> "$RN_FAVICON_TEST/requests"
if [[ "${!#}" != *"domain=first.example.org&"* ]]; then
    exec cat "$RN_FAVICON_TEST/icon.png"
fi
for ((i=0; i<200; i++)); do
    if [[ -f "$RN_FAVICON_TEST/release" ]]; then
        exec cat "$RN_FAVICON_TEST/icon.png"
    fi
    sleep 0.025
done
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    session.set_env(
        "PATH",
        &format!(
            "{}:{}",
            session.dir.display(),
            std::env::var("PATH").unwrap()
        ),
    );
    let directory = session.dir.to_str().unwrap().to_owned();
    session.set_env("RN_FAVICON_TEST", &directory);
    let mut store = rn::clipboard::Store::open(&session.path("data/rn")).unwrap();
    let limits = rn::clipboard::Limits {
        max_entries: 100,
        max_total: 1 << 20,
    };
    for (i, text) in [
        "https://second.example.org/find-this?secret#fragment".into(),
        "https://offscreen.example.org/unused".into(),
    ]
    .into_iter()
    .chain((0..35).map(|i| format!("Text entry {i}")))
    .chain([
        "https://fast.example.org/current-viewport".into(),
        "https://first.example.org/another-path".into(),
        "https://FIRST.example.org:8443/private-path?secret#fragment".into(),
    ])
    .enumerate()
    {
        store
            .insert("text/plain", text.as_bytes(), i as i64, limits)
            .unwrap();
    }
    drop(store);

    let requests = || fs::read_to_string(session.path("requests")).unwrap_or_default();
    let wait = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "favicon requests: {}",
                requests()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    session.rn(&["open", "clipboard"]);
    wait(&|| requests().contains("domain=first.example.org&"));
    wait(&|| session.path("cache/rn/favicons/fast.example.org").exists());

    session.rn(&["open", "clipboard", "find-this"]);
    session.wait_titles("query while favicon fetch is blocked", |titles| {
        titles == ["https://second.example.org/find-this?secret#fragment"]
    });
    assert!(!session.path("cache/rn/favicons/first.example.org").exists());

    wait(&|| {
        session
            .path("cache/rn/favicons/second.example.org")
            .exists()
    });
    assert!(!session.path("cache/rn/favicons/first.example.org").exists());
    fs::write(session.path("release"), "").unwrap();
    wait(&|| session.path("cache/rn/favicons/first.example.org").exists());
    session.rn(&["open", "clipboard"]);
    std::thread::sleep(Duration::from_millis(300));
    let observed = requests();
    let mut observed: Vec<_> = observed.lines().collect();
    observed.sort_unstable();
    assert_eq!(
        observed,
        [
            "https://www.google.com/s2/favicons?domain=fast.example.org&sz=32",
            "https://www.google.com/s2/favicons?domain=first.example.org&sz=32",
            "https://www.google.com/s2/favicons?domain=second.example.org&sz=32",
        ]
    );
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn calculator_answers_in_root_and_in_its_own_view() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    session.rn(&["open", "root", "12*7"]);
    session.wait_titles("root for 12*7", |t| t.first().is_some_and(|t| t == "84"));
    session.rn(&["open", "root", "25c"]);
    session.wait_titles("root for 25c", |t| {
        t.starts_with(&["77 °F".into(), "298.15 K".into()])
    });
    // A word is not a calculation in root; the calculator's view tries it.
    session.rn(&["open", "root", "pi"]);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !session
            .wait_titles("root for pi", |_| true)
            .iter()
            .any(|t| t.starts_with('≈'))
    );
    session.rn(&["open", "calc", "pi"]);
    session.wait_titles("calc for pi", |t| t == ["≈ 3.1415926536"]);
}

#[test]
fn root_clears_the_previous_calculation_while_searching_for_files() {
    let Some(session) = session_with_files(&["inventory.txt"]) else {
        return;
    };
    session.rn(&["open", "root", "25c"]);
    wait_for_index(&session);
    session.wait_titles("temperature conversion", |t| {
        t.starts_with(&["77 °F".into(), "298.15 K".into()])
    });

    session.rn(&["open", "root", "inventory"]);
    let rows = session.rows();
    assert!(
        rows.iter()
            .all(|[title, ..]| title != "77 °F" && title != "298.15 K"),
        "previous calculation still visible: {rows:?}"
    );
    session.wait_titles("file search", |t| t.iter().any(|t| t == "inventory.txt"));
}

#[test]
fn the_newest_calculation_replaces_pending_work() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "calc", "2^100000000"]);
    session.rn(&["type", "12*7"]);
    session.rn(&["type", "9*9"]);
    assert_eq!(
        session.wait_titles("latest calculation", |t| t == ["81"]),
        ["81"]
    );
}

#[test]
fn footer_shows_the_configured_time_and_the_keys_for_the_selection() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[footer]\ntime_format = \"%Y\"\nshow_date = false\n",
    )
    .unwrap();
    session.rn(&["toggle"]);
    session.rn(&["toggle"]);
    std::thread::sleep(Duration::from_millis(300));
    copy(&session, &[], b"footer entry");
    session.rn(&["open", "clipboard"]);
    session.wait_titles("history", |t| t == ["footer entry"]);
    let year = glib_year();
    let footer = session.rn(&["footer"]).0;
    assert_eq!(
        footer.trim_end(),
        format!("{year}\t1 item\tCopy ↵ | Actions Alt+↵")
    );
    assert_eq!(
        actions(&session),
        [
            "Copy ↵",
            "Pin Ctrl+P",
            "Delete Del",
            "Pause recording Ctrl+Shift+P"
        ]
    );

    session.rn(&["open", "calc", "6*7"]);
    session.wait_titles("calc for 6*7", |t| t == ["42"]);
    let footer = session.rn(&["footer"]).0;
    assert_eq!(
        footer.trim_end(),
        format!("{year}\t\tCopy ↵ | Actions Alt+↵")
    );
    assert_eq!(
        actions(&session),
        ["Copy result ↵", "Copy with expression Ctrl+↵"]
    );

    // An empty format hides the clock; `rn reload` reads it.
    std::fs::write(
        config.join("config.toml"),
        "[footer]\ntime_format = \"\"\nshow_date = false\n",
    )
    .unwrap();
    session.rn(&["reload"]);
    assert!(session.rn(&["footer"]).0.starts_with("\t\tCopy ↵"));

    // The date follows the time, and shows without it.
    std::fs::write(
        config.join("config.toml"),
        "[footer]\ntime_format = \"\"\ndate_format = \"on %Y\"\n",
    )
    .unwrap();
    session.rn(&["reload"]);
    let footer = session.rn(&["footer"]).0;
    assert!(
        footer.starts_with(&format!(" on {year}\t\tCopy ↵")),
        "{footer}"
    );

    std::fs::write(
        config.join("config.toml"),
        "[footer]\ntime_format = \"%Y\"\ndate_format = \"on %Y\"\n",
    )
    .unwrap();
    session.rn(&["reload"]);
    assert!(
        session
            .rn(&["footer"])
            .0
            .starts_with(&format!("{year} on {year}\t\tCopy ↵"))
    );
}

#[test]
fn emoji_prefix_finds_by_name_copies_and_lists_the_last_pick_first() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "root", ""]);
    session.rn(&["type", "e: rocket"]);
    session.wait_titles("rocket", |titles| {
        titles.first().map(String::as_str) == Some("Rocket")
    });
    assert_eq!(
        session.rows()[0][2],
        "*:rocket:",
        "selected, with its shortcode"
    );
    session.rn(&["press", "Return"]);
    let clipboard = session
        .command("wl-paste")
        .arg("--no-newline")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(clipboard.stdout).unwrap(), "🚀");
    session.rn(&["open", "emoji", ""]);
    session.wait_titles("rocket first", |titles| {
        titles.first().map(String::as_str) == Some("Rocket")
    });
    assert!(
        session.rows().len() == 100,
        "the list up to its cap, not only picks"
    );
}

#[test]
fn calendar_prefix_opens_a_month_and_copies_the_navigated_date() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let dir = session.path("config/rn");
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.toml");
    let window = "[window]\nwidth = 420\nheight = 440\n";
    std::fs::write(&config, window).unwrap();
    let status = || {
        session
            .rn(&["footer"])
            .0
            .split('\t')
            .nth(1)
            .unwrap_or_default()
            .to_string()
    };
    let selected_date = || {
        session
            .rows()
            .first()
            .map(|row| row[0].clone())
            .unwrap_or_default()
    };
    session.rn(&["open", "root", ""]);
    session.rn(&["type", "cal: 2024-01-31"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let shown = selected_date();
        let (mem, _) = session.rn(&["mem"]);
        if shown == "Wed, Jan 31, 2024" && mem.contains("surface 420x440,") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{shown}, {mem}");
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(status(), "");
    session.rn(&["press", "Page_Down"]);
    assert_eq!(selected_date(), "Thu, Feb 29, 2024");
    session.rn(&["press", "Right"]);
    assert_eq!(selected_date(), "Fri, Mar 1, 2024");
    session.rn(&["press", "shift+Page_Up"]);
    assert_eq!(selected_date(), "Wed, Mar 1, 2023");
    std::fs::write(
        &config,
        format!("{window}\n[footer]\ntime_format = \"%Y\"\ndate_format = \"%A, %B %-d, %Y | %F | %F | %F | %F\"\n"),
    )
    .unwrap();
    session.rn(&["reload"]);
    assert_eq!(
        selected_date(),
        "Wednesday, March 1, 2023 | 2023-03-01 | 2023-03-01 | 2023-03-01 | 2023-03-01"
    );
    assert!(
        session
            .rn(&["footer"])
            .0
            .starts_with(&format!("{} ", glib_year()))
    );
    assert!(session.rn(&["mem"]).0.contains("surface 420x440,"));
    session.rn(&["type", "2023-02-29"]);
    assert_eq!(status(), "Enter a date, time or relative offset");
    session.rn(&["press", "Return"]);
    assert_eq!(status(), "Enter a date, time or relative offset");
    session.rn(&["type", "2024-02"]);
    assert_eq!(status(), "");
    assert_eq!(
        selected_date(),
        "Thursday, February 1, 2024 | 2024-02-01 | 2024-02-01 | 2024-02-01 | 2024-02-01"
    );
    std::fs::write(
        &config,
        format!("{window}\n[footer]\ndate_format = \"%d. %B %Y.\"\n"),
    )
    .unwrap();
    session.rn(&["reload"]);
    session.rn(&["type", "29. February 2024."]);
    assert_eq!(selected_date(), "29. February 2024.");
    assert!(
        session
            .rn(&["query", "calendar", "29. February 2024."])
            .0
            .trim_end()
            .ends_with("\t2024-02-29")
    );
    let local_date = session.command("date").arg("+%d. %B %Y.").output().unwrap();
    session.rn(&["press", "ctrl+Home"]);
    assert_eq!(
        selected_date(),
        String::from_utf8(local_date.stdout).unwrap().trim()
    );
    std::fs::write(&config, format!("{window}\n[footer]\ndate_format = \"\"\n")).unwrap();
    session.rn(&["reload"]);
    assert_eq!(status(), "");
    let result = session.rn(&["query", "calendar", "3 days ago"]).0;
    let (_, expected_date) = result.trim_end().rsplit_once('\t').unwrap();
    assert!(chrono::NaiveDate::parse_from_str(expected_date, "%F").is_ok());
    session.rn(&["type", "3 days ago"]);
    session.rn(&["press", "ctrl+c"]);
    let clipboard = session
        .command("wl-paste")
        .arg("--no-newline")
        .output()
        .unwrap();
    assert!(clipboard.status.success());
    assert_eq!(clipboard.stdout, expected_date.as_bytes());
    assert!(session.rn(&["footer"]).0.trim().is_empty());
}

/// Waits until the window's surface has a size that `matches`.
fn wait_size(session: &Session, matches: &dyn Fn(u32, u32) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (mem, _) = session.rn(&["mem"]);
        if let Some((width, height)) = mem
            .split_once("surface ")
            .and_then(|(_, rest)| rest.split_once(','))
            .and_then(|(size, _)| size.split_once('x'))
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            && matches(width, height)
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{mem}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn window_dimensions_apply_to_full_and_compact_views() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let dir = session.path("config/rn");
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.toml");
    std::fs::write(&config, "[window]\nwidth = 760\nheight = 440\n").unwrap();

    let wait_size = |matches: &dyn Fn(u32, u32) -> bool| wait_size(&session, matches);
    session.rn(&["open", "root", ""]);
    wait_size(&|w, h| w == 760 && h < 150);
    session.rn(&["type", "report"]);
    wait_size(&|w, h| (w, h) == (760, 440));
    session.rn(&["type", ""]);
    wait_size(&|w, h| w == 760 && h < 150);

    session.rn(&["open", "files", ""]);
    wait_size(&|w, h| (w, h) == (760, 440));
    session.rn(&["open", "clipboard", ""]);
    wait_size(&|w, h| (w, h) == (760, 440));
    std::fs::write(&config, "[window]\nwidth = 800\nheight = 480\n").unwrap();
    session.rn(&["reload"]);
    wait_size(&|w, h| (w, h) == (800, 480));
    session.rn(&["open", "ai", ""]);
    wait_size(&|w, h| (w, h) == (800, 480));

    std::fs::write(&config, "[window]\ncompact = false\n").unwrap();
    session.rn(&["reload"]);
    session.rn(&["open", "root", ""]);
    wait_size(&|w, h| (w, h) == (960, 620));
}

#[test]
fn views_open_at_their_own_size() {
    let Some(session) = Session::try_start() else {
        return;
    };
    common::add_script(
        &session,
        "names",
        "#!/bin/sh\n# @title Names\n# @mode list\necho one\n",
    );
    let config = session.path("config/rn/config.toml");
    let general = "[window]\nwidth = 760\nheight = 440\ncompact = false\n";
    let views = "[views.root]\nwidth = 700\n[views.files]\nheight = 500\n\
                 [views.calc]\nwidth = 640\nheight = 420\n";
    let calendar = "[views.calendar]\nwidth = 1000\nheight = 640\n";
    std::fs::write(&config, format!("{general}{views}{calendar}")).unwrap();
    let is = |width, height| wait_size(&session, &|w, h| (w, h) == (width, height));

    session.rn(&["open", "root", ""]);
    is(700, 440);
    session.rn(&["open", "files", ""]);
    is(760, 500);
    session.rn(&["open", "calendar", ""]);
    is(1000, 640);
    // Back to root, and to the calendar by its prefix.
    session.rn(&["press", "BackSpace"]);
    is(700, 440);
    session.rn(&["type", "cal: "]);
    is(1000, 640);

    // Compact: its own width, and its height once something is typed.
    session.rn(&["open", "calc", ""]);
    wait_size(&session, &|w, h| w == 640 && h < 150);
    session.rn(&["type", "2+2"]);
    is(640, 420);

    // A script's view is no part of root's settings.
    session.rn(&["run", "names"]);
    is(760, 440);
    session.rn(&["open", "root", ""]);
    is(700, 440);

    // A new size applies to the view shown, and to no other.
    session.rn(&["open", "calendar", ""]);
    is(1000, 640);
    let calendar = "[views.calendar]\nwidth = 900\nheight = 600\n";
    std::fs::write(&config, format!("{general}{views}{calendar}")).unwrap();
    session.rn(&["reload"]);
    is(900, 600);
    session.rn(&["toggle", "calendar"]);
    session.rn(&["open", "files", ""]);
    is(760, 500);
}

#[test]
fn a_size_given_to_a_command_is_for_that_call() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let script = |name, mode| {
        let text = format!("#!/bin/sh\n# @title {name}\n# @mode {mode}\necho one\n");
        common::add_script(&session, name, &text);
    };
    script("names", "list");
    script("words", "output");
    script("quiet", "silent");
    std::fs::write(
        session.path("config/rn/config.toml"),
        "[window]\nwidth = 760\nheight = 440\ncompact = false\n\
         [views.calendar]\nwidth = 1000\nheight = 640\n",
    )
    .unwrap();
    let is = |width, height| wait_size(&session, &|w, h| (w, h) == (width, height));

    session.rn(&["toggle", "--size", "900x600", "calendar"]);
    is(900, 600);
    // Another view has its own again, and so has this one opened without.
    session.rn(&["press", "BackSpace"]);
    is(760, 440);
    session.rn(&["type", "cal: "]);
    is(1000, 640);
    // The view shown already is resized where it is.
    session.rn(&["open", "--size", "900x600", "calendar"]);
    is(900, 600);
    session.rn(&["open", "calendar"]);
    is(1000, 640);
    session.rn(&["toggle", "--size", "900x600", "calendar"]);
    session.rn(&["toggle", "--size", "880x580", "apps"]);
    is(880, 580);
    session.rn(&["toggle", "apps"]);
    session.rn(&["toggle", "apps"]);
    is(760, 440);

    for name in ["names", "words"] {
        session.rn(&["run", "--size", "820x560", name]);
        is(820, 560);
        session.rn(&["run", name]);
        session.rn(&["run", name]);
        is(760, 440);
    }
    // One without a view keeps no size for the next.
    session.rn(&["run", "--size", "820x560", "quiet"]);
    session.rn(&["open", "apps"]);
    is(760, 440);

    let (text, _) = session.rn(&["open", "--size", "big", "apps"]);
    assert!(text.contains("--size takes a width and a height"), "{text}");
    // After the name it is part of the query.
    session.rn(&["open", "apps", "--size", "900x600"]);
    is(760, 440);
}

fn glib_year() -> String {
    let out = std::process::Command::new("date")
        .arg("+%Y")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn resuming_an_empty_clipboard_keeps_the_first_copy() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "clipboard"]);
    assert_eq!(session.rn(&["clip", "pause"]).0.trim(), "paused");
    assert_eq!(session.rn(&["clip", "resume"]).0.trim(), "recording");
    std::thread::sleep(Duration::from_millis(300));
    copy(&session, &[], b"first");
    session.wait_titles("first copy after resume", |titles| titles == ["first"]);
}

#[test]
fn a_paused_clipboard_records_nothing_until_resumed() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    session.rn(&["toggle"]);
    std::thread::sleep(Duration::from_millis(300));
    copy(&session, &[], b"before");
    session.rn(&["open", "clipboard"]);
    session.wait_titles("history", |t| t == ["before"]);

    assert_eq!(session.rn(&["clip", "pause"]).0.trim(), "paused");
    copy(&session, &[], b"while paused");
    std::thread::sleep(Duration::from_millis(300));
    assert!(session.rn(&["footer"]).0.contains("1 item · paused\t"));
    assert!(actions(&session).contains(&"Resume recording Ctrl+Shift+P".into()));

    // The pause outlasts the daemon.
    session.rn(&["quit"]);
    assert_eq!(
        session.rn(&["clip"]).0.trim(),
        "rn: the daemon is not running"
    );
    session.rn(&["toggle"]);
    session.rn(&["toggle"]);
    assert_eq!(session.rn(&["clip"]).0.trim(), "paused");

    // Resuming does not record what the clipboard got while paused.
    assert_eq!(session.rn(&["clip", "toggle"]).0.trim(), "recording");
    std::thread::sleep(Duration::from_millis(300));
    copy(&session, &[], b"after");
    session.rn(&["open", "clipboard"]);
    let titles = session.wait_titles("history", |t| t.len() == 2);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(titles, ["after", "before"]);
    assert_eq!(
        session.wait_titles("history", |_| true),
        ["after", "before"]
    );
}

#[test]
fn scripts_run_from_a_key_and_show_in_root_and_their_view() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "mark.sh",
        "#!/bin/sh\n# @title Mark the day\n# @arg what \"What\" done\n\
         echo \"$1 $RN_ARG_what $RN_PHASE\" >> \"$HOME/marks\"\n",
    );
    // From a key binding: runs, shows nothing.
    assert_eq!(session.rn(&["run", "mark", "by key"]).0, "");
    assert_eq!(wait_file(&session, "marks"), "by key by key run\n");
    assert!(
        session.rn(&["rows"]).0.is_empty(),
        "the window stays hidden"
    );

    // Added while the daemon runs: read at the next show.
    add_script(
        &session,
        "quiet",
        "#!/bin/sh\n# @title Quiet hours\n# @root no\n# @subtitle Mute everything\n",
    );
    let (out, _) = session.rn(&["run", "nothing"]);
    assert!(out.contains("no script nothing"), "{out}");
    assert!(out.contains("mark, quiet"), "{out}");

    session.rn(&["open", "root", "mark"]);
    let rows = session.rows();
    assert!(
        rows.iter()
            .any(|r| r[0] == "Mark the day" && r[1] == "rn run mark" && r[2].ends_with("Script")),
        "{rows:?}"
    );
    session.rn(&["open", "root", "quiet"]);
    assert!(!session.rows().iter().any(|r| r[0] == "Quiet hours"));

    // The view lists every script, the one used first.
    session.rn(&["open", "scripts", ""]);
    let titles = session.wait_titles("scripts", |t| t.len() == 2);
    assert_eq!(titles, ["Mark the day", "Quiet hours"]);
    session.rn(&["open", "scripts", "mute"]);
    assert_eq!(
        session.wait_titles("mute", |t| t.len() == 1),
        ["Quiet hours"]
    );
}

#[test]
fn output_scripts_stream_into_their_view_and_stop_on_hide() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "hello",
        "#!/bin/sh\n# @title Hello\n# @mode output\necho one; echo two\n",
    );
    add_script(
        &session,
        "broken",
        "#!/bin/sh\n# @mode output\necho partial; echo 'no such thing' >&2; exit 3\n",
    );
    add_script(
        &session,
        "slow",
        "#!/bin/sh\n# @mode output\necho started; sleep 1; touch \"$HOME/late\"\n",
    );
    let status = || {
        session
            .rn(&["footer"])
            .0
            .split('\t')
            .nth(1)
            .unwrap_or("")
            .to_string()
    };

    session.rn(&["run", "hello"]);
    assert_eq!(
        session.wait_titles("hello", |t| t.len() == 2),
        ["one", "two"]
    );
    for _ in 0..100 {
        if status() == "Done" {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(status(), "Done");
    assert!(session.rn(&["footer"]).0.contains("Copy output ↵"));
    // Its key again hides it.
    session.rn(&["run", "hello"]);
    assert!(session.rows().is_empty());

    session.rn(&["run", "broken"]);
    let lines = session.wait_titles("broken", |t| t.len() == 2);
    assert_eq!(lines, ["partial", "no such thing"]);
    assert_eq!(status(), "Exit code 3: no such thing");

    // Hiding stops a run, and what it started.
    session.rn(&["run", "slow"]);
    session.wait_titles("slow", |t| t == ["started"]);
    session.rn(&["toggle", "root"]);
    assert!(session.rows().is_empty(), "root, not the script");
    assert!(!session.rn(&["footer"]).0.trim().is_empty(), "still shown");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!session.path("home").join("late").exists());
}

/// Waits for the command whose output is shown to end well.
fn wait_done(session: &Session) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !session.rn(&["footer"]).0.contains("Done") {
        assert!(std::time::Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for `file` under the session's home, and reads it.
fn wait_file(session: &Session, file: &str) -> String {
    let path = session.path("home").join(file);
    for _ in 0..250 {
        if let Ok(text) = std::fs::read_to_string(&path)
            && !text.is_empty()
        {
            return text;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no {file}");
}

#[test]
fn a_script_does_not_start_after_a_timeout_spent_on_the_clipboard() {
    use std::os::unix::fs::PermissionsExt;
    let Some(mut session) = Session::try_start() else {
        return;
    };
    let bin = session.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("wl-paste");
    let slow = "#!/bin/sh\n[ \"$1\" = --watch ] && exec sleep 60\n\
                exec sleep 1.6\n";
    std::fs::write(&path, slow).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let search = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    session.set_env("PATH", &search);
    let text = "#!/bin/sh\n# @title Mark\n# @mode output\n# @timeout 1\n\
                touch \"$HOME/started\"\n";
    add_script(&session, "mark", text);

    session.rn(&["run", "mark"]);
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!session.path("home/started").exists());
}

#[test]
fn list_and_live_scripts_list_rows_and_select_one() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "pick",
        r#"#!/bin/sh
# @title Pick
# @mode list
if [ "$1" = select ]; then echo "$2 $RN_PHASE $RN_QUERY" > "$HOME/picked"; exit; fi
printf 'alpha\tfirst\nbeta\tsecond\t\tB-value\ngamma\n'
"#,
    );
    add_script(
        &session,
        "find",
        r#"#!/bin/sh
# @mode live
if [ "$1" = select ]; then echo "$2" > "$HOME/found"; exit; fi
for w in apple apricot banana; do case $w in "$1"*) echo $w;; esac; done
"#,
    );

    // A list script runs once; typing filters its rows.
    session.rn(&["run", "pick"]);
    let titles = session.wait_titles("pick", |t| t.len() == 3);
    assert_eq!(titles, ["alpha", "beta", "gamma"]);
    session.rn(&["type", "bet"]);
    assert_eq!(session.wait_titles("bet", |t| t.len() == 1), ["beta"]);
    assert_eq!(session.rows()[0][1], "second");
    assert!(session.rn(&["footer"]).0.contains("Select ↵"));
    assert_eq!(session.rn(&["press", "Return"]).0, "");
    assert_eq!(wait_file(&session, "picked"), "B-value select bet\n");
    assert!(session.rows().is_empty(), "hidden after a pick");

    // A live script runs again for every query.
    session.rn(&["run", "find"]);
    let titles = session.wait_titles("find", |t| t.len() == 3);
    assert_eq!(titles, ["apple", "apricot", "banana"]);
    session.rn(&["type", "ap"]);
    let titles = session.wait_titles("find ap", |t| t.len() == 2);
    assert_eq!(titles, ["apple", "apricot"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "found"), "apricot\n");
}

#[test]
fn arg_fields_feed_a_script_and_keep_their_values() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "greet",
        r#"#!/bin/sh
# @mode live
# @arg who "Who" ~
# @arg tone
if [ "$1" = select ]; then echo "$2 $RN_ARG_who" > "$HOME/greeted"; exit; fi
printf '%s\t%s\n' "$RN_ARG_who" "$RN_ARG_tone"
"#,
    );
    add_script(
        &session,
        "note",
        "#!/bin/sh\n# @title Jotter\n# @arg file \"File\" ~/notes\n\
         echo \"$1 $RN_ARG_file\" > \"$HOME/noted\"\n",
    );
    let home = session.path("home").to_string_lossy().into_owned();

    // The default, with ~ expanded; Tab moves to each field and round.
    session.rn(&["run", "greet"]);
    assert_eq!(
        session.wait_titles("default", |t| t.len() == 1),
        [home.as_str()]
    );
    assert!(session.rn(&["footer"]).0.contains("Next field Tab"));
    session.rn(&["press", "Tab"]);
    session.rn(&["type", "world"]);
    session.wait_titles("who", |t| t == ["world"]);
    session.rn(&["press", "Tab"]);
    session.rn(&["type", "warm"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while session.rows().first().map(|r| r[1].as_str()) != Some("warm") {
        assert!(std::time::Instant::now() < deadline, "{:?}", session.rows());
        std::thread::sleep(Duration::from_millis(50));
    }
    session.rn(&["press", "Tab"]);
    // Back in the search field: BackSpace on it empty leaves the view, so
    // it must not have stayed in a field.
    session.rn(&["type", "q"]);
    session.wait_titles("query", |t| t == ["world"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "greeted"), "world world\n");

    // Shown again: the values it ran with.
    session.rn(&["run", "greet"]);
    session.wait_titles("remembered", |t| t == ["world"]);
    session.rn(&["press", "Escape"]);

    // A silent script with fields opens its view from root first.
    session.rn(&["open", "root", "Jotter"]);
    session.wait_titles("root", |t| t.first().is_some_and(|t| t == "Jotter"));
    session.rn(&["press", "Return"]);
    assert!(session.rn(&["footer"]).0.contains("Next field Tab"));
    session.rn(&["press", "Tab"]);
    session.rn(&["type", "~/todo"]);
    session.rn(&["press", "Return"]);
    let todo = format!("{home}/todo");
    assert_eq!(wait_file(&session, "noted"), format!("{todo} {todo}\n"));
}

#[test]
fn ctrl_return_searches_text_in_the_selected_folder() {
    let Some(session) =
        session_with_files(&["first zqxscope/note.txt", "second zqxscope/note.txt"])
    else {
        return;
    };
    add_script(
        &session,
        "text",
        r#"#!/bin/sh
# @title Search text
# @mode live
# @prefix t
# @arg dir "Directory" ~
if [ "$RN_PHASE" = select ]; then
    printf '%s\n' "$RN_ARG_dir" > "$HOME/scoped"
elif [ -n "$RN_QUERY" ]; then
    printf '%s\n' "$RN_ARG_dir"
fi
"#,
    );
    session.rn(&["toggle"]);
    wait_for_index(&session);

    let home = session.path("home");
    for (view, name) in [("root", "first zqxscope"), ("files", "second zqxscope")] {
        let path = home.join(name);
        let path = path.to_str().unwrap();
        session.rn(&["open", view, name]);
        session.wait_titles("selected folder", |rows| {
            rows.first().is_some_and(|row| row == name)
        });
        assert!(actions(&session).contains(&"Search text Ctrl+↵".into()));
        session.rn(&["press", "ctrl+Return"]);
        assert!(session.rows().is_empty());
        assert!(!session.rn(&["footer"]).0.contains("Next field"));
        session.rn(&["type", "needle"]);
        session.wait_titles("scoped search", |rows| rows == [path]);
        session.rn(&["press", "Return"]);
        assert_eq!(wait_file(&session, "scoped"), format!("{path}\n"));
        std::fs::remove_file(home.join("scoped")).unwrap();
    }

    session.rn(&["run", "text"]);
    assert!(session.rn(&["footer"]).0.contains("Next field Tab"));
    session.rn(&["type", "needle"]);
    session.wait_titles("standalone search", |rows| rows == [home.to_str().unwrap()]);
}

/// Widgets are made a page of rows at a time.
#[test]
fn rows_past_the_first_page_are_reached_by_key() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "many",
        "#!/bin/sh\n# @title Many\n# @mode live\n\
         if [ \"$1\" = select ]; then echo \"$2\" > \"$HOME/picked\"; exit; fi\n\
         seq 1 500\n",
    );
    session.rn(&["run", "many"]);
    session.wait_titles("many rows", |rows| rows.len() == 500);
    for _ in 0..249 {
        session.rn(&["press", "Down"]);
    }
    session.rn(&["press", "Return"]);
    let picked = session.path("home").join("picked");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&picked).unwrap_or_default() != "250\n" {
        assert!(std::time::Instant::now() < deadline, "row 250 not picked");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn text_search_directory_requires_the_picker() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "text",
        "#!/bin/sh\n# @title Search text\n# @prefix t\n# @mode live\n# @arg dir \"Directory\" ~\nprintf '%s\\t%s\\n' \"$RN_ARG_dir\" \"$RN_QUERY\"\n",
    );
    session.rn(&["run", "text"]);
    let home = session.path("home").to_string_lossy().into_owned();
    session.wait_titles("Text search", |rows| rows == [home.as_str()]);
    session.rn(&["press", "Tab"]);
    assert!(session.rn(&["type", "/tmp"]).0.contains("read-only"));
    session.rn(&["press", "ctrl+w"]);
    for _ in 0..2 {
        session.rn(&["press", "ctrl+o"]);
        session.rn(&["press", "Escape"]);
        assert_eq!(session.rows()[0][0], home);
    }
    session.rn(&["press", "Tab"]);
    session.rn(&["type", "needle"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(row) = session.rows().first()
            && row[1] == "needle"
        {
            assert_eq!(row[0], home);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "search did not rerun");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_script_prefix_opens_its_view_from_root() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "cities",
        "#!/bin/sh\n# @title Cities\n# @mode list\n# @prefix ci\n\
         [ \"$1\" = select ] && exit\nprintf 'Belgrade\\nBerlin\\nParis\\n'\n",
    );
    add_script(
        &session,
        "note",
        "#!/bin/sh\n# @title Note\n# @prefix n\necho \"$RN_QUERY\" > \"$HOME/note\"\n",
    );
    session.rn(&["toggle"]);
    session.rn(&["type", ":"]);
    let rows = session.rows();
    assert!(
        rows.iter()
            .any(|r| r[0] == "Cities" && r[1].starts_with("ci:")),
        "{rows:?}"
    );

    session.rn(&["type", "ci: be"]);
    let titles = session.wait_titles("ci: be", |t| t.len() == 2);
    assert_eq!(titles, ["Belgrade", "Berlin"]);

    // A silent script's prefix: one row, run with what was typed.
    session.rn(&["type", ""]);
    session.rn(&["press", "BackSpace"]);
    session.rn(&["type", "n: buy milk"]);
    assert_eq!(session.wait_titles("n:", |t| t.len() == 1), ["Note"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "note"), "buy milk\n");
}

#[test]
fn view_prefixes_follow_the_config_and_free_ones_go_to_scripts() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "cities",
        "#!/bin/sh\n# @title Cities\n# @mode list\n# @prefix e\nprintf 'Belgrade\\nParis\\n'\n",
    );
    session.rn(&["toggle"]);
    // The default: e: is the emoji view's, not the script's.
    session.rn(&["type", "e: rocket"]);
    session.wait_titles("e: rocket", |t| t.iter().any(|t| t.contains("ocket")));

    let config = session.path("config").join("rn/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[views.emoji]\nprefix = \"em\"\n").unwrap();
    session.rn(&["reload"]);
    session.rn(&["toggle", "root"]);
    session.rn(&["type", ":"]);
    let rows = session.rows();
    for (title, prefix) in [("Emoji", "em:"), ("Cities", "e:"), ("Files", "f:")] {
        assert!(
            rows.iter()
                .any(|r| r[0] == title && r[1].starts_with(prefix)),
            "{title} {prefix} in {rows:?}"
        );
    }
    session.rn(&["type", "em: rocket"]);
    session.wait_titles("em: rocket", |t| t.iter().any(|t| t.contains("ocket")));
    session.rn(&["toggle", "root"]);
    session.rn(&["type", "e: par"]);
    session.wait_titles("e: par", |t| t == ["Paris"]);
}

#[test]
fn every_scripts_run_when_the_daemon_starts() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "fetch",
        "#!/bin/sh\n# @every 12h\n# @root no\necho fetched > \"$HOME/fetched\"\n",
    );
    session.rn(&["toggle"]);
    assert_eq!(wait_file(&session, "fetched"), "fetched\n");
    let (check, _) = session.rn(&["check"]);
    assert!(check.contains("rn run fetch   every 12h"), "{check}");
}

#[test]
fn currencies_convert_in_root_and_the_calculator_with_the_rates_file() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let cache = session.path("cache").join("rn");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("rates"), "EUR\t1\nUSD\t1.25\nRSD\t117.5\n").unwrap();
    session.rn(&["open", "root", "10 eur in usd"]);
    let titles = session.wait_titles("root", |t| t.first().is_some_and(|s| s == "12.50 USD"));
    assert_eq!(titles[0], "12.50 USD");
    session.rn(&["open", "calc", "235 rsd to eur"]);
    assert_eq!(session.wait_titles("calc", |t| !t.is_empty())[0], "2 EUR");
}

#[test]
fn root_shows_one_row_for_a_time_conversion() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let (query, value) = ("2026-12-14 3pm GMT to CET", "2026-12-14 4:00 PM");
    session.rn(&["open", "root", query]);
    let titles = session.wait_titles("root", |t| t.first().is_some_and(|s| s == value));
    assert!(!titles.iter().any(|t| t == "2026-12-14 15:00:00"));
    session.rn(&["type", "90 min to hours"]);
    session.wait_titles("duration", |t| t.first().is_some_and(|s| s == "1.5 hours"));
    session.rn(&["type", query]);
    session.wait_titles("root", |t| t.first().is_some_and(|s| s == value));
    session.rn(&["press", "Return"]);
    let paste = session
        .command("wl-paste")
        .arg("--no-newline")
        .output()
        .unwrap();
    assert_eq!(paste.stdout, value.as_bytes());
}

/// `rn dmenu` with `input` on stdin, running until the menu closes.
fn dmenu(session: &Session, options: &[&str], input: &str) -> std::process::Child {
    use std::io::Write;
    let mut child = session
        .command(common::RN)
        .arg("dmenu")
        .args(options)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child
}

/// The exit status and stdout of a finished `rn dmenu`.
fn picked(child: std::process::Child) -> (bool, String) {
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn dmenu_prints_the_pick_or_what_was_typed() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    let menu = dmenu(
        &session,
        &["-p", "Fruit"],
        "apple\nbanana\tyellow\t\tB\ncherry\n",
    );
    let titles = session.wait_titles("menu", |t| t.len() == 3);
    assert_eq!(titles, ["apple", "banana", "cherry"]);
    session.rn(&["type", "ban"]);
    session.wait_titles("ban", |t| t == ["banana"]);
    session.rn(&["press", "Return"]);
    assert_eq!(picked(menu), (true, "B\n".into()));
    assert!(session.rows().is_empty(), "hidden after the pick");

    // Nothing to pick: Return gives what was typed.
    let menu = dmenu(&session, &["-n", "Search in"], "");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !session.rn(&["footer"]).0.contains("Use what was typed") {
        assert!(std::time::Instant::now() < deadline, "no empty menu");
        std::thread::sleep(Duration::from_millis(20));
    }
    session.rn(&["type", "free text"]);
    session.rn(&["press", "Return"]);
    assert_eq!(picked(menu), (true, "free text\n".into()));

    // Escape, or another menu, closes it with nothing picked.
    let first = dmenu(&session, &[], "one\n");
    session.wait_titles("first", |t| t == ["one"]);
    let second = dmenu(&session, &[], "two\n");
    assert_eq!(picked(first), (false, String::new()));
    session.wait_titles("second", |t| t == ["two"]);
    session.rn(&["press", "Escape"]);
    assert_eq!(picked(second), (false, String::new()));
}

#[test]
fn dmenu_with_a_preview_still_picks_any_row() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let home = session.path("home");
    std::fs::write(home.join("note.txt"), "hello").unwrap();
    // A file, a folder, and a line that names neither.
    let menu = dmenu(
        &session,
        &["--preview", "-n", "Files"],
        "~/note.txt\n~\nneither\n",
    );
    session.wait_titles("menu", |t| t == ["~/note.txt", "~", "neither"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    assert_eq!(picked(menu), (true, "neither\n".into()));
}

#[test]
fn built_in_commands_and_live_scripts_share_root_ranking() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let config = session.path("config/rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[window]\ncompact = false\n[weather]\nplaces = []\n",
    )
    .unwrap();
    add_script(&session, "other-calendar", "#!/bin/sh\n# @title Calendar\n");
    add_script(
        &session,
        "text",
        "#!/bin/sh\n# @title Search text\n# @mode live\n# @prefix t\nprintf 'Matching text\\n'\n",
    );

    let first_calendar = || {
        session
            .rows()
            .into_iter()
            .find(|row| row[0] == "Calendar")
            .unwrap()[2]
            .trim_start_matches('*')
            .to_string()
    };
    session.rn(&["open", "root", "clndr"]);
    session.wait_titles("fuzzy calendars", |titles| {
        titles.iter().filter(|title| *title == "Calendar").count() == 2
    });
    assert_eq!(first_calendar(), "Script");
    session.rn(&["type", "cal: 2024-02-29"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while session.rows().first().map(|row| row[0].as_str()) != Some("Thu, Feb 29, 2024") {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    session.rn(&["open", "root", "clndr"]);
    session.wait_titles("used calendar", |titles| {
        titles.iter().filter(|title| *title == "Calendar").count() == 2
    });
    assert_eq!(first_calendar(), "cal:");

    session.rn(&["type", "w:"]);
    session.wait_titles("weather view", |titles| titles == ["Weather"]);
    session.rn(&["open", "root", ""]);
    session.rn(&["type", "t: needle"]);
    session.wait_titles("text view", |titles| titles == ["Matching text"]);
    session.rn(&["open", "root", ""]);
    session.wait_titles("recent commands", |titles| {
        ["Calendar", "Weather", "Search text"]
            .iter()
            .all(|command| titles.iter().take(3).any(|title| title == command))
    });
}

#[test]
fn root_lists_what_is_used_most_before_typing_unless_compact() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(&session, "zz-tool", "#!/bin/sh\n# @title Zz tool\n");
    // Apps of its own, so the list fills on a system with few.
    let apps = session.path("data").join("applications");
    std::fs::create_dir_all(&apps).unwrap();
    for n in 0..12 {
        let entry = format!("[Desktop Entry]\nType=Application\nName=App {n}\nExec=true\n");
        std::fs::write(apps.join(format!("rn-test-{n}.desktop")), entry).unwrap();
    }
    // rn's own entry is for other menus, not its own list.
    let own = "[Desktop Entry]\nType=Application\nName=App 99\nExec=rn toggle\n";
    std::fs::write(apps.join("rn.desktop"), own).unwrap();
    // Compact, the default: the field alone.
    session.rn(&["toggle"]);
    std::thread::sleep(Duration::from_millis(200));
    assert!(session.rows().is_empty());
    assert!(session.rn(&["mem"]).0.contains("list shown false"));

    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[window]\ncompact = false\n").unwrap();
    session.rn(&["reload"]);
    let titles = session.wait_titles("not compact", |t| !t.is_empty());
    // Enough to fill the list.
    assert!(titles.len() > 8, "{titles:?}");
    assert!(
        !titles.contains(&"Zz tool".to_string()),
        "unused: {titles:?}"
    );
    assert!(titles.contains(&"App 9".to_string()), "{titles:?}");
    assert!(
        !titles.contains(&"App 99".to_string()),
        "own entry: {titles:?}"
    );
    assert!(session.rn(&["mem"]).0.contains("list shown true"));

    // Used once, it comes first the next time the window opens.
    session.rn(&["run", "zz-tool"]);
    session.rn(&["toggle"]);
    session.wait_titles("used first", |t| t.first().is_some_and(|t| t == "Zz tool"));
}

#[test]
fn a_view_set_compact_lists_only_once_something_is_typed() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let apps = session.path("data").join("applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("zqx.desktop"),
        "[Desktop Entry]\nType=Application\nName=Zqx Alpha\nExec=true\n",
    )
    .unwrap();
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    let config = config.join("config.toml");
    let views = ["apps", "files", "clipboard", "scripts", "weather", "emoji"];
    let compact: String = views
        .iter()
        .map(|view| format!("[views.{view}]\ncompact = true\n"))
        .collect();
    std::fs::write(&config, compact).unwrap();
    let alone = || {
        let mem = session.rn(&["mem"]).0;
        mem.contains("list shown false") && mem.contains("rows 0")
    };

    for view in views {
        session.rn(&["toggle", view]);
        assert!(alone(), "{view}: {}", session.rn(&["mem"]).0);
    }
    // A copy recorded meanwhile is not listed behind the field.
    session.rn(&["open", "clipboard", ""]);
    copy(&session, &[], b"zqx copied");
    std::thread::sleep(Duration::from_millis(300));
    assert!(alone(), "{}", session.rn(&["mem"]).0);
    session.rn(&["type", "zqx"]);
    session.wait_titles("the copy", |t| t == ["zqx copied"]);

    session.rn(&["open", "apps", ""]);
    session.rn(&["type", "zqx"]);
    session.wait_titles("typed", |t| t == ["Zqx Alpha"]);
    assert!(session.rn(&["mem"]).0.contains("list shown true"));
    session.rn(&["type", ""]);
    assert!(alone(), "cleared: {}", session.rn(&["mem"]).0);

    // The shown view follows a change of its setting.
    std::fs::write(&config, "[views.apps]\ncompact = false\n").unwrap();
    session.rn(&["reload"]);
    session.wait_titles("full again", |t| t.contains(&"Zqx Alpha".to_string()));
    assert!(session.rn(&["mem"]).0.contains("list shown true"));
}

/// A stand-in for `xdg-open` that writes what it was given to `~/opened`.
fn fake_xdg_open(session: &mut Session) {
    use std::os::unix::fs::PermissionsExt;
    let bin = session.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("xdg-open");
    std::fs::write(&path, "#!/bin/sh\necho \"$@\" > \"$HOME/opened\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let search = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    session.set_env("PATH", &search);
}

#[test]
fn web_prefixes_open_an_engines_search_page() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_xdg_open(&mut session);
    session.rn(&["toggle"]);
    session.rn(&["type", "gh: rn launcher"]);
    session.wait_titles("gh", |t| t == ["Search GitHub for “rn launcher”"]);
    assert_eq!(
        session.rows()[0][1],
        "https://github.com/search?q=rn%20launcher&type=repositories"
    );
    assert!(session.rn(&["footer"]).0.contains("Open in browser"));
    session.rn(&["press", "Return"]);
    assert_eq!(
        wait_file(&session, "opened"),
        "https://github.com/search?q=rn%20launcher&type=repositories\n"
    );

    // web: is the default engine; : lists the engines.
    session.rn(&["toggle"]);
    session.rn(&["type", "web: sway"]);
    session.wait_titles("web", |t| t == ["Search DuckDuckGo for “sway”"]);
    session.rn(&["press", "Escape"]);
    session.rn(&["toggle"]);
    session.rn(&["type", ":"]);
    let rows = session.rows();
    assert!(
        rows.iter()
            .any(|r| r[0] == "Arch Wiki" && r[1].starts_with("aw:")),
        "{rows:?}"
    );
}

/// A stand-in for `curl` answering Open-Meteo's geocoding and forecast
/// requests from files, and logging the URLs to `~/curl.log`.
fn fake_curl(session: &mut Session) {
    use std::os::unix::fs::PermissionsExt;
    let home = session.path("home");
    std::fs::write(
        home.join("places.json"),
        r#"{"results":[
            {"name":"Testville","latitude":45.0,"longitude":20.0,"country":"Testland"},
            {"name":"Testburg","latitude":46.0,"longitude":21.0,"country":"Testland"}]}"#,
    )
    .unwrap();
    std::fs::write(
        home.join("forecast.json"),
        r#"{"current":{"time":"2026-12-12T10:30","temperature_2m":3.2,
        "apparent_temperature":0.6,"relative_humidity_2m":80,"weather_code":3,
        "is_day":1,"wind_speed_10m":10.4},
        "hourly":{"time":["2026-12-12T10:00","2026-12-12T11:00"],
        "temperature_2m":[3.0,4.0],"weather_code":[3,61],"is_day":[1,1]},
        "daily":{"time":["2026-12-12","2026-12-13"],"weather_code":[3,71],
        "temperature_2m_max":[5.0,2.0],"temperature_2m_min":[-1.0,-3.0]}}"#,
    )
    .unwrap();
    std::fs::write(
        home.join("testburg.json"),
        r#"{"results":[{"name":"Testburg","latitude":46.0,"longitude":21.0,"country":"Testland"}]}"#,
    )
    .unwrap();
    let bin = session.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("curl");
    std::fs::write(
        &path,
        "#!/bin/sh\nfor url; do :; done\necho \"$url\" >> \"$HOME/curl.log\"\n\
         case $url in *name=Testburg*) cat \"$HOME/testburg.json\";;\n\
         *geocoding*) cat \"$HOME/places.json\";; *) cat \"$HOME/forecast.json\";; esac\n",
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let search = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    session.set_env("PATH", &search);
}

#[test]
fn weather_shows_in_root_and_its_view_from_the_background_fetch() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_curl(&mut session);
    // An app named for a weather word, before the apps are read.
    let apps = session.path("data").join("applications");
    std::fs::create_dir_all(&apps).unwrap();
    let radar = "[Desktop Entry]\nType=Application\nName=Rain Radar\nExec=true\n";
    std::fs::write(apps.join("rain-radar.desktop"), radar).unwrap();
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[weather]\nplaces = [\"Testville\"]\n",
    )
    .unwrap();

    session.rn(&["open", "root", "weather"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let row = loop {
        let rows = session.rows();
        if let Some(row) = rows
            .iter()
            .find(|r| r[0] == "Weather" && r[1].contains('°'))
        {
            break row.clone();
        }
        assert!(std::time::Instant::now() < deadline, "{rows:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(row[1], "3 °C, overcast, feels 1 °C");
    assert!(row[2].ends_with("Testville, Testland"), "{row:?}");
    assert!(session.path("cache").join("rn/weather.json").exists());
    // Home's reading by the clock, with its icon.
    let footer = session.rn(&["footer"]).0;
    let time = footer.split('\t').next().unwrap_or_default();
    assert!(time.ends_with(" weather-overcast 3 °C"), "{footer}");

    // Ranked like the rest: an app named for what is typed comes first.
    std::fs::write(
        config.join("config.toml"),
        "[weather]\nplaces = [\"Testville\"]\n[window]\ncompact = false\n",
    )
    .unwrap();
    session.rn(&["reload"]);
    session.rn(&["open", "root", "rain"]);
    let titles = session.wait_titles("rain", |t| {
        t.iter().any(|t| t == "Weather") && t.iter().any(|t| t == "Rain Radar")
    });
    let at = |name: &str| titles.iter().position(|t| t == name).unwrap();
    assert!(at("Rain Radar") < at("Weather"), "{titles:?}");

    // Nothing typed: only once used, as apps are.
    session.rn(&["open", "root", ""]);
    let titles = session.wait_titles("top", |t| !t.is_empty());
    assert!(!titles.iter().any(|t| t == "Weather"), "{titles:?}");
    session.rn(&["open", "root", "weather"]);
    let titles = session.wait_titles("weather", |t| t.iter().any(|t| t == "Weather"));
    for _ in 0..titles.iter().position(|t| t == "Weather").unwrap() {
        session.rn(&["press", "Down"]);
    }
    session.rn(&["press", "Return"]);
    session.wait_titles("w:", |t| t.len() == 5);
    session.rn(&["open", "root", ""]);
    session.wait_titles("used", |t| t.iter().any(|t| t == "Weather"));

    // w: now, the next hours, the days.
    session.rn(&["open", "weather", ""]);
    let titles = session.wait_titles("w:", |t| t.len() == 5);
    assert_eq!(
        titles,
        ["3 °C, overcast", "3 °C", "4 °C", "-1 – 5 °C", "-3 – 2 °C"]
    );
    assert_eq!(session.rows()[4][2], "Sun 13");

    // Another place: its first match, the others to pick from.
    session.rn(&["type", "Test"]);
    let titles = session.wait_titles("w: Test", |t| t.len() == 6);
    assert_eq!(titles[5], "Testburg, Testland");
    for _ in 0..5 {
        session.rn(&["press", "Down"]);
    }
    session.rn(&["press", "Return"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !session
        .rows()
        .first()
        .is_some_and(|r| r[2].ends_with("Testburg, Testland"))
    {
        assert!(std::time::Instant::now() < deadline, "{:?}", session.rows());
        std::thread::sleep(Duration::from_millis(50));
    }

    // No place set: the row says how to set one.
    std::fs::write(config.join("config.toml"), "[weather]\nplaces = []\n").unwrap();
    session.rn(&["reload"]);
    session.rn(&["open", "root", "weather"]);
    let rows = session.rows();
    assert!(
        rows.iter()
            .any(|r| r[0] == "Weather" && r[1].starts_with("Set your place")),
        "{rows:?}"
    );
}

/// A stand-in for `curl` answering Google Translate from `~/<code>.json`
/// after the text posted, which it logs with the language to `~/curl.log`.
fn fake_translate(session: &mut Session) {
    use std::os::unix::fs::PermissionsExt;
    let home = session.path("home");
    let reply = |text: &str| format!(r#"[[["{text}","x",null,null,1]],null,"en"]"#);
    std::fs::write(home.join("en.json"), reply("good morning")).unwrap();
    std::fs::write(home.join("de.json"), reply("Guten Morgen")).unwrap();
    std::fs::write(home.join("sr.json"), reply("Добро јутро")).unwrap();
    let bin = session.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("curl");
    std::fs::write(
        &path,
        "#!/bin/sh\nfor url; do :; done\nto=${url##*tl=}\n\
         echo \"$to $(cat)\" >> \"$HOME/curl.log\"\n\
         [ -f \"$HOME/$to.json\" ] || { echo 'curl: (22) error: 429' >&2; exit 22; }\n\
         cat \"$HOME/$to.json\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let search = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    session.set_env("PATH", &search);
}

#[test]
fn a_text_is_translated_in_l_and_copied() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_translate(&mut session);
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    let languages = |list: &str| {
        let text = format!("[translate]\nlanguages = [{list}]\n");
        std::fs::write(config.join("config.toml"), text).unwrap();
    };
    languages("\"en\", \"German\", \"sr-Latn\"");
    let log = || std::fs::read_to_string(session.path("home").join("curl.log")).unwrap_or_default();

    // The languages configured, but the one the text is in.
    session.rn(&["toggle"]);
    session.rn(&["type", "l: good morning"]);
    session.wait_titles("l:", |t| t == ["Guten Morgen", "Dobro jutro"]);
    let rows = session.rows();
    assert_eq!(rows[0][1], "English to German");
    assert_eq!(rows[1][1], "English to Serbian Latin");
    assert!(session.rn(&["footer"]).0.contains("Copy"));
    let mut asked: Vec<String> = log().lines().map(String::from).collect();
    asked.sort();
    let text = "q=good%20morning";
    assert_eq!(
        asked,
        [
            format!("de {text}"),
            format!("en {text}"),
            format!("sr {text}")
        ]
    );

    // Return right after typing waits for the text typed.
    session.rn(&["open", "translate", "good night to german"]);
    session.rn(&["press", "Return"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let pasted = loop {
        let out = session
            .command("wl-paste")
            .arg("--no-newline")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if !text.is_empty() {
            break text;
        }
        assert!(std::time::Instant::now() < deadline, "nothing copied");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(pasted, "Guten Morgen");
    assert!(log().ends_with("de q=good%20night\n"), "{}", log());

    // What went wrong is said, and so is a text needing no translation.
    session.rn(&["open", "translate", "hello to french"]);
    session.wait_titles("429", |t| t == ["Could not translate"]);
    assert_eq!(session.rows()[0][1], "(22) error: 429");
    languages("\"en\"");
    session.rn(&["reload"]);
    session.rn(&["open", "translate", "hello"]);
    session.wait_titles("same", |t| t == ["Already in English"]);

    // Root finds the view by name.
    session.rn(&["open", "root", "translate"]);
    session.wait_titles("root", |t| t.iter().any(|t| t == "Translate"));
}

#[test]
fn a_text_left_before_typing_paused_is_not_sent() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_translate(&mut session);
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    let text = "[translate]\nlanguages = [\"de\"]\n[weather]\nenabled = false\n";
    std::fs::write(config.join("config.toml"), text).unwrap();
    session.rn(&["toggle"]);
    session.rn(&["open", "translate", "for another view"]);
    session.rn(&["open", "apps"]);
    session.rn(&["open", "translate", "to be hidden"]);
    session.rn(&["press", "Escape"]);
    // Well past the pause it waits for.
    std::thread::sleep(Duration::from_millis(900));
    let log = session.path("home").join("curl.log");
    assert!(!log.exists(), "{:?}", std::fs::read_to_string(log));

    // Shown again as it was left, it is looked up.
    session.rn(&["open", "translate", "to be hidden"]);
    session.wait_titles("translated", |t| t == ["Guten Morgen"]);
    let sent = std::fs::read_to_string(log).unwrap();
    assert_eq!(sent, "de q=to%20be%20hidden\n");
}

#[test]
fn more_weather_places_list_in_w_and_open_from_the_cache() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    fake_curl(&mut session);
    let config = session.path("config").join("rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[weather]\nplaces = [\"Testville\", \"46, 21\"]\n",
    )
    .unwrap();
    session.rn(&["open", "weather", ""]);
    let titles = session.wait_titles("overview", |t| t.len() == 2);
    // A name is looked up; coordinates are their own name.
    assert_eq!(titles, ["Testville, Testland", "46.00, 21.00"]);
    assert_eq!(session.rows()[0][1], "3 °C, overcast, feels 1 °C");
    assert_eq!(session.rows()[0][2], "*Home");
    assert!(
        session
            .path("cache")
            .join("rn/weather-places.json")
            .exists()
    );

    // Return on a place: its forecast, from the cache, not fetched again.
    let fetches = || std::fs::read_to_string(session.path("home").join("curl.log")).unwrap();
    assert_eq!(
        fetches().matches("geocoding").count(),
        1,
        "coordinates are not looked up: {}",
        fetches()
    );
    let before = fetches().lines().count();
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while session.rows().len() != 5 {
        assert!(std::time::Instant::now() < deadline, "{:?}", session.rows());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(session.rows()[0][2].ends_with("46.00, 21.00"));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(fetches().lines().count(), before, "{}", fetches());
}

#[test]
fn tab_in_root_opens_the_chat_with_the_query() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["toggle"]);
    session.rn(&["type", "what is rn"]);
    session.rn(&["press", "Tab"]);
    assert!(session.rows().is_empty(), "the greeting, no messages");
    // Emptied, BackSpace goes back to root; ai: is the chat too.
    session.rn(&["type", ""]);
    assert!(session.rn(&["footer"]).0.contains("Back"));
    session.rn(&["press", "BackSpace"]);
    session.rn(&["type", "ai: hi"]);
    assert!(session.rows().is_empty());
    session.rn(&["type", ""]);
    assert!(session.rn(&["footer"]).0.contains("Back"));
    session.rn(&["press", "BackSpace"]);
    session.rn(&["type", "6*7"]);
    session.wait_titles("root", |t| t.first().is_some_and(|t| t == "42"));
}

/// Points `[ai]` at tests/fake-codex and tests/fake-claude, which log to
/// `~/codex.log` and `~/claude.log`; `default` answers first.
fn fake_ai(session: &Session, default: &str) {
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    std::fs::write(
        session.path("config").join("rn/config.toml"),
        format!(
            "[ai]\ndefault = \"{default}\"\n\
             [ai.backends.codex]\ntype = \"codex\"\ncommand = \"{tests}/fake-codex\"\n\
             [ai.backends.claude]\ntype = \"claude\"\ncommand = \"{tests}/fake-claude\"\n"
        ),
    )
    .unwrap();
}

/// The chat's messages, from `rn rows`, once `done` holds.
fn wait_chat(session: &Session, done: impl Fn(&[[String; 3]]) -> bool) -> Vec<[String; 3]> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let rows = session.rows();
        if done(&rows) {
            return rows;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "chat stuck at {rows:?}"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_codex_pid(session: &Session, method: &str, previous: u64) -> u64 {
    let log = session.path("home").join("codex.log");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for line in std::fs::read_to_string(&log).unwrap_or_default().lines() {
            let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if message["method"] == method
                && let Some(pid) = message["pid"].as_u64()
                && pid != previous
            {
                return pid;
            }
        }
        assert!(std::time::Instant::now() < deadline, "no new {method}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_codex_exit(pid: u64) {
    let process = std::path::PathBuf::from(format!("/proc/{pid}"));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while process.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "Codex {pid} stayed running"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn closing_ai_reaps_codex_during_startup_and_streaming() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    session.set_env("FAKE_CODEX_INIT_DELAY", "1");
    std::fs::create_dir_all(session.path("config").join("rn")).unwrap();
    fake_ai(&session, "codex");

    session.rn(&["toggle"]);
    session.rn(&["press", "Tab"]);
    let starting = wait_codex_pid(&session, "initialize", 0);
    session.rn(&["press", "BackSpace"]);
    wait_codex_exit(starting);

    session.rn(&["press", "Tab"]);
    let ready = wait_codex_pid(&session, "model/list", starting);
    session.rn(&["type", "slow question"]);
    session.rn(&["press", "Return"]);
    wait_chat(&session, |rows| {
        rows.len() == 2 && rows[1][0] == "You said: "
    });
    session.rn(&["toggle", "ai"]);
    assert!(session.rows().is_empty(), "the window is hidden");
    wait_codex_exit(ready);

    session.rn(&["toggle", "ai"]);
    assert_eq!(session.rows()[1][0], "You said: ");
    session.rn(&["press", "ctrl+n"]);
    session.rn(&["type", "again"]);
    session.rn(&["press", "Return"]);
    wait_chat(&session, |r| r.len() == 2 && r[1][0] == "You said: again");
    let restarted = wait_codex_pid(&session, "turn/start", ready);
    session.rn(&["press", "BackSpace"]);
    wait_codex_exit(restarted);
}

#[test]
fn tab_in_root_asks_ai_and_the_reply_streams_in() {
    let Some(session) = Session::try_start() else {
        return;
    };
    std::fs::create_dir_all(session.path("config").join("rn")).unwrap();
    fake_ai(&session, "codex");
    session.rn(&["toggle"]);
    // Tab with a query: the question, in the chat's input.
    session.rn(&["type", "what is rn"]);
    session.rn(&["press", "Tab"]);
    assert!(session.rows().is_empty(), "the greeting, no messages");
    assert!(session.rn(&["footer"]).0.contains("Send"));
    // The pickers fill from the backend's models; the question goes with
    // the default model and its default effort.
    let log = session.path("home").join("codex.log");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&log)
        .unwrap_or_default()
        .contains("model/list")
    {
        assert!(std::time::Instant::now() < deadline, "no model/list");
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(200));
    session.rn(&["press", "Return"]);
    let rows = wait_chat(&session, |r| {
        r.len() == 2 && r[1][0] == "You said: what is rn"
    });
    assert_eq!(rows[0][..2], ["what is rn".to_string(), "user".into()]);
    assert_eq!(rows[1][1], "assistant");

    // The same thread for the next question; a failure says why.
    session.rn(&["type", "fail now"]);
    session.rn(&["press", "Return"]);
    wait_chat(&session, |r| {
        r.len() == 4 && r[3][0].contains("the model refused")
    });
    let log = std::fs::read_to_string(&log).unwrap();
    assert_eq!(log.matches("thread/start").count(), 1, "{log}");
    let turn = log.lines().find(|l| l.contains("turn/start")).unwrap();
    assert!(turn.contains(r#""model": "gpt-fast""#), "{turn}");
    assert!(turn.contains(r#""effort": "low""#), "{turn}");

    // Ctrl+N: a new conversation, in a new thread; BackSpace in the empty
    // input goes back to root.
    assert!(session.rn(&["footer"]).0.contains("New chat"));
    session.rn(&["press", "ctrl+n"]);
    assert!(session.rows().is_empty());
    session.rn(&["type", "again"]);
    session.rn(&["press", "Return"]);
    wait_chat(&session, |r| r.len() == 2 && r[1][0] == "You said: again");
    let log = std::fs::read_to_string(session.path("home").join("codex.log")).unwrap();
    assert_eq!(log.matches("thread/start").count(), 2, "{log}");
    session.rn(&["press", "BackSpace"]);
    session.rn(&["type", "ai: hello"]);
    // ai: is the chat too, with what follows in its input.
    assert!(session.rn(&["footer"]).0.contains("Send"));
    assert_eq!(session.rows().len(), 2, "the conversation as left");
}

#[test]
fn the_default_backend_answers_and_others_wait_in_the_picker() {
    let Some(session) = Session::try_start() else {
        return;
    };
    std::fs::create_dir_all(session.path("config").join("rn")).unwrap();
    fake_ai(&session, "claude");
    session.rn(&["toggle"]);
    session.rn(&["type", "ai: hello"]);
    // The models of both are listed before the question goes.
    let codex = session.path("home").join("codex.log");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&codex)
        .unwrap_or_default()
        .contains("model/list")
    {
        assert!(std::time::Instant::now() < deadline, "no model/list");
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(200));
    session.rn(&["press", "Return"]);
    wait_chat(&session, |r| r.len() == 2 && r[1][0] == "You said: hello");
    let claude = std::fs::read_to_string(session.path("home").join("claude.log")).unwrap();
    assert!(claude.contains(r#""asked": "hello""#), "{claude}");
    assert!(claude.contains("--model=opus"), "{claude}");
    let codex = std::fs::read_to_string(&codex).unwrap();
    assert!(!codex.contains("turn/start"), "{codex}");
}

#[test]
fn stalled_clipboard_transfer_leaves_the_daemon_responsive() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    let Some(mut session) = Session::try_start() else {
        return;
    };
    let helper = session.path("wl-copy");
    fs::write(
        &helper,
        r#"#!/bin/sh
if [ ! -f "$HOME/started" ]; then
    touch "$HOME/started"
    exec sleep 20
fi
cat > "$HOME/copied"
exit 7
"#,
    )
    .unwrap();
    fs::set_permissions(helper, fs::Permissions::from_mode(0o700)).unwrap();
    session.set_env(
        "PATH",
        &format!(
            "{}:{}",
            session.dir.display(),
            std::env::var("PATH").unwrap()
        ),
    );
    let mut store = rn::clipboard::Store::open(&session.path("data/rn")).unwrap();
    let limits = rn::clipboard::Limits {
        max_entries: 0,
        max_total: 0,
    };
    store
        .insert("text/plain", &vec![b'x'; 1 << 20], 1, limits)
        .unwrap();
    session.rn(&["open", "clipboard"]);
    session.wait_titles("clipboard payload", |titles| titles.len() == 1);
    let first = session
        .command(common::RN)
        .args(["press", "Return"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.path("home/started").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let (reply, elapsed) = session.rn(&["mem"]);
    assert!(
        reply.starts_with("pss ") && elapsed < Duration::from_secs(1),
        "{reply} {elapsed:?}"
    );
    let result = first.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("timed out"));
    session.rn(&["open", "calc", "6*7"]);
    session.wait_titles("calculator", |titles| !titles.is_empty());
    let (reply, _) = session.rn(&["press", "Return"]);
    assert!(reply.contains("wl-copy exited"), "{reply}");
    assert_eq!(fs::read(session.path("home/copied")).unwrap(), b"42");
}

#[test]
fn quick_actions_run_by_key_and_ask_when_told_to() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let config = session.path("config/rn");
    let home = session.path("home");
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("jotter.desktop"),
        "[Desktop Entry]\nType=Application\nName=Jotter\nExec=sh -c \"echo app > app\"\n",
    )
    .unwrap();
    add_script(
        &session,
        "note",
        "#!/bin/sh\n# @title Note\necho script > \"$HOME/script\"\n",
    );
    let write_config = |extra: &str| {
        std::fs::write(
            config.join("config.toml"),
            format!(
                r#"
[[quick.power]]
key = "s"
title = "Suspend"
command = "echo suspend >> ~/lower"
[[quick.power]]
key = "Shift+s"
title = "Shutdown"
command = "echo off >> ~/upper"
warning = true
[[quick.power]]
title = "Broken"
[[quick.main]]
key = "j"
app = "jotter"
[[quick.main]]
key = "n"
script = "note"
[[quick.main]]
key = "Alt+p"
title = "Power"
command = "{rn} quick power"
[[quick.main]]
key = "F5"
title = "Fresh"
command = "echo fresh > ~/fresh"
[[quick.main]]
key = "Ctrl+Alt+w"
title = "Wide"
command = "echo wide >> ~/wide"
{extra}"#,
                rn = common::RN
            ),
        )
        .unwrap();
    };
    write_config("");

    // In the config's order, the bad action left out; again closes it.
    session.rn(&["quick", "power"]);
    let titles = session.wait_titles("power", |t| !t.is_empty());
    assert_eq!(titles, ["Suspend", "Shutdown"]);
    assert_eq!(session.rows()[1][2], "Shift+s");
    session.rn(&["quick", "power"]);
    assert!(session.rows().is_empty(), "hidden by the second run");

    // A key runs its action, and only its own.
    session.rn(&["quick", "power"]);
    assert_eq!(session.rn(&["press", "s"]).0, "");
    assert_eq!(wait_file(&session, "lower"), "suspend\n");
    assert!(session.rows().is_empty(), "hidden after the action");
    assert!(!home.join("upper").exists());

    // The warning opens on Cancel, and a held key does not answer it.
    let ask = ["Are you sure?", "Cancel", "Shutdown"];
    let selected = || session.rows().iter().position(|r| r[2].starts_with('*'));
    session.rn(&["quick", "power"]);
    session.rn(&["press", "shift+S"]);
    session.wait_titles("warning", |t| t == ask);
    assert_eq!(session.rows()[0][1], "echo off >> ~/upper");
    session.rn(&["press", "shift+S"]);
    session.rn(&["press", "s"]);
    assert!(session.rn(&["type", "x"]).0.contains("a warning is open"));
    session.wait_titles("still the warning", |t| t == ask);
    assert_eq!(selected(), Some(1));

    // Return on Cancel, or Escape, goes back to the menu.
    for key in ["Return", "Escape"] {
        session.rn(&["press", key]);
        session.wait_titles("back", |t| t == ["Suspend", "Shutdown"]);
        session.rn(&["press", "shift+S"]);
        session.wait_titles("warning", |t| t == ask);
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(!home.join("upper").exists(), "cancelled, yet it ran");

    // Hidden with the warning open, it is the menu again when shown.
    session.rn(&["press", "Right"]);
    assert_eq!(selected(), Some(2));
    session.rn(&["quick", "power"]);
    assert!(session.rows().is_empty(), "hidden");
    session.rn(&["quick", "power"]);
    session.wait_titles("menu again", |t| t == ["Suspend", "Shutdown"]);
    session.rn(&["press", "shift+S"]);
    session.wait_titles("warning", |t| t == ask);
    session.rn(&["press", "Tab"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "upper"), "off\n");
    assert!(session.rows().is_empty(), "hidden after the action");

    // With text in the field a key is text, and filters.
    session.rn(&["quick", "power"]);
    session.rn(&["type", "shut"]);
    session.wait_titles("filtered", |t| t == ["Shutdown"]);
    assert!(session.rn(&["press", "s"]).0.contains("does nothing here"));
    session.rn(&["press", "Escape"]);
    assert_eq!(wait_file(&session, "lower"), "suspend\n");

    // Apps and scripts, under their own names.
    session.rn(&["quick", "main"]);
    let titles = session.wait_titles("main", |t| !t.is_empty());
    assert_eq!(titles, ["Jotter", "Note", "Power", "Fresh", "Wide"]);
    session.rn(&["press", "j"]);
    assert_eq!(wait_file(&session, "app"), "app\n");
    session.rn(&["quick", "main"]);
    session.rn(&["press", "n"]);
    assert_eq!(wait_file(&session, "script"), "script\n");

    // With text in the field too: Alt and a function key are not text. One
    // menu opens another.
    session.rn(&["quick", "main"]);
    session.rn(&["type", "note"]);
    session.wait_titles("filtered", |t| t == ["Note"]);
    assert_eq!(session.rn(&["press", "F5"]).0, "");
    assert_eq!(wait_file(&session, "fresh"), "fresh\n");
    session.rn(&["quick", "main"]);
    session.rn(&["type", "note"]);
    assert_eq!(session.rn(&["press", "alt+p"]).0, "");
    session.wait_titles("nested", |t| t.first().is_some_and(|t| t == "Suspend"));

    // Ctrl+W deletes a word; with Alt too it is a key like any other.
    session.rn(&["quick", "main"]);
    session.rn(&["type", "note"]);
    session.wait_titles("filtered", |t| t == ["Note"]);
    assert_eq!(session.rn(&["press", "ctrl+alt+w"]).0, "");
    assert_eq!(wait_file(&session, "wide"), "wide\n");

    // Root is itself again after a menu, and a reload brings a new one.
    session.rn(&["open", "root", "Jotter"]);
    session.wait_titles("root", |t| t.first().is_some_and(|t| t == "Jotter"));
    let error = session.rn(&["quick", "new"]).0;
    assert!(error.contains("the menus are main, power"), "{error}");
    write_config("[[quick.new]]\ntitle = \"New\"\ncommand = \"true\"\n");
    session.rn(&["reload"]);
    session.rn(&["quick", "new"]);
    session.wait_titles("new", |t| t == ["New"]);
}

#[test]
fn reopening_the_same_root_query_shows_new_scripts_and_uses() {
    // The file comes last: once it is listed, root has nothing to wait for.
    let Some(session) = session_with_files(&["zorblnote.txt"]) else {
        return;
    };
    add_script(&session, "zorbla", "#!/bin/sh\n# @title Zorbla\n");
    session.rn(&["toggle"]);
    wait_for_index(&session);
    let shows = |what: &str, scripts: &[&str]| {
        session.rn(&["open", "root", "zorbl"]);
        session.wait_titles(what, |t| {
            t.starts_with(&scripts.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                && t.contains(&"zorblnote.txt".to_string())
        });
    };
    shows("one script", &["Zorbla"]);
    add_script(&session, "zorblu", "#!/bin/sh\n# @title Zorblu\n");
    session.rn(&["run", "zorblu"]);
    shows("the new script, used", &["Zorblu", "Zorbla"]);
    for _ in 0..4 {
        session.rn(&["run", "zorbla"]);
    }
    shows("the script used more", &["Zorbla", "Zorblu"]);
}

#[test]
fn quick_menus_and_scripts_rank_with_the_apps_in_root() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let config = session.path("config/rn");
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("zorble.desktop"),
        "[Desktop Entry]\nType=Application\nName=Zorble\nExec=true\n",
    )
    .unwrap();
    std::fs::write(
        config.join("config.toml"),
        r#"
[quick.zorbla]
icon = "system-shutdown"
[[quick.zorbla.actions]]
key = "q"
title = "Quuxify"
command = "echo ran > ~/ran"
[quick.zorblock]
enabled = false
[[quick.zorblock.actions]]
title = "Secret"
command = "true"
"#,
    )
    .unwrap();
    let menu_first = || {
        session.rn(&["open", "root", "zorbl"]);
        let titles = session.wait_titles("root", |t| t.len() >= 2);
        assert!(!titles.contains(&"Zorblock".to_string()), "{titles:?}");
        assert!(titles.contains(&"Zorble".to_string()), "{titles:?}");
        titles[0] == "Zorbla"
    };

    // Alike matches, so the app, listed first, leads. Opened by its key the
    // menu gains nothing; picked here, it leads.
    assert!(!menu_first());
    session.rn(&["quick", "zorbla"]);
    session.rn(&["press", "Escape"]);
    assert!(!menu_first());
    session.rn(&["open", "root", "quuxify"]);
    session.wait_titles("by its action", |t| {
        t.first().is_some_and(|t| t == "Zorbla")
    });
    let row = session.rows().remove(0);
    assert_eq!(row, ["Zorbla", "Quuxify", "*Menu"]);
    session.rn(&["press", "Return"]);
    session.wait_titles("the menu", |t| t == ["Quuxify"]);
    assert_eq!(session.rn(&["press", "q"]).0, "");
    assert_eq!(wait_file(&session, "ran"), "ran\n");
    assert!(menu_first());

    // A script the same: used more, it leads the menu and the app.
    add_script(&session, "zorblu", "#!/bin/sh\n# @title Zorblu\n");
    for _ in 0..3 {
        session.rn(&["run", "zorblu"]);
    }
    session.rn(&["open", "root", "zorbl"]);
    let titles = session.wait_titles("a used script", |t| t.len() >= 3);
    assert_eq!(titles[..3], ["Zorblu", "Zorbla", "Zorble"]);

    // Disabled while root lists it, it leaves the list.
    let path = config.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace("[quick.zorbla]", "[quick.zorbla]\nenabled = false");
    std::fs::write(&path, text).unwrap();
    session.rn(&["reload"]);
    session.wait_titles("without the menu", |t| {
        t.starts_with(&["Zorblu".into(), "Zorble".into()]) && !t.contains(&"Zorbla".into())
    });

    // The same with the window hidden, and the query still in the field.
    let write_enabled = |enabled: bool| {
        let text = std::fs::read_to_string(&path).unwrap();
        let (old, new) = (
            format!("enabled = {}", !enabled),
            format!("enabled = {enabled}"),
        );
        std::fs::write(&path, text.replacen(&old, &new, 1)).unwrap();
        session.rn(&["reload"]);
    };
    write_enabled(true);
    session.wait_titles("the menu is back", |t| t.contains(&"Zorbla".into()));
    session.rn(&["press", "Escape"]);
    write_enabled(false);
    session.rn(&["open", "root", "zorbl"]);
    session.wait_titles("hidden, without the menu", |t| {
        t.contains(&"Zorble".into()) && !t.contains(&"Zorbla".into())
    });

    // Out of the search, yet there.
    session.rn(&["quick", "zorblock"]);
    session.wait_titles("disabled", |t| t == ["Secret"]);
}

#[test]
fn quick_menus_use_display_titles_and_skip_unavailable_actions() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let apps = session.path("data/applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("vendor.desktop"),
        "[Desktop Entry]\nType=Application\nName=Quuxify\nExec=true\n",
    )
    .unwrap();
    add_script(&session, "helper", "#!/bin/sh\n# @title Frobnicate\n");
    std::fs::write(
        session.path("config/rn/config.toml"),
        r#"
[quick.emptytest]
[[quick.toolbox]]
app = "vendor"
[[quick.toolbox]]
script = "helper"
[[quick.toolbox]]
app = "missing-app"
key = "x"
warning = true
[[quick.toolbox]]
script = "missing-script"
key = "y"
warning = true
"#,
    )
    .unwrap();
    for query in ["Quuxify", "Frobnicate"] {
        session.rn(&["open", "root", query]);
        session.wait_titles("menu by action title", |t| t.iter().any(|v| v == "Toolbox"));
        let row = session
            .rows()
            .into_iter()
            .find(|r| r[0] == "Toolbox")
            .unwrap();
        assert!(row[1].starts_with("Quuxify, Frobnicate"), "{row:?}");
    }
    assert!(session.rn(&["quick", "emptytest"]).0.contains("no menu"));
    session.rn(&["quick", "toolbox"]);
    let titles = session.wait_titles("toolbox", |t| t.len() == 4);
    for (i, key) in [(2, "x"), (3, "y")] {
        assert!(session.rows()[i][2].is_empty());
        assert!(session.rn(&["press", key]).0.contains("does nothing here"));
        session.rn(&["type", &titles[i]]);
        session.wait_titles("missing target", |t| t == [titles[i].clone()]);
        session.rn(&["press", "Return"]);
        assert_eq!(session.rows()[0][0], titles[i]);
        session.rn(&["type", ""]);
        session.wait_titles("all actions", |t| t == titles);
    }
    add_script(&session, "helper", "#!/bin/sh\n# @title RenamedHelper\n");
    session.rn(&["reload"]);
    session.rn(&["open", "root", "RenamedHelper"]);
    session.wait_titles("updated title", |t| t.iter().any(|v| v == "Toolbox"));
}

#[test]
fn calendar_conversions_switch_between_grid_and_copyable_rows() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "calendar", "2024-01-31 + 1 month"]);
    assert!(session.rows()[0][0].contains("Feb 29, 2024"));
    session.rn(&["type", "14:30 + 2h"]);
    session.wait_titles("local time", |rows| rows == ["16:30"]);
    assert!(
        session
            .rn(&["query", "calendar", "14:30 + 2h"])
            .0
            .trim_end()
            .ends_with("\t16:30")
    );
    let query = "2026-12-16 15:00 Belgrade to Tokyo";
    session.rn(&["type", query]);
    let expected = [
        "2026-12-16 23:00:00",
        "2026-12-16 15:00:00",
        "2026-12-16 14:00:00",
    ];
    session.wait_titles("timezone results", |rows| rows == expected);
    let cli = session.rn(&["query", "calendar", query]).0;
    assert_eq!(
        cli.lines()
            .map(|line| line.split('\t').next_back().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    session.rn(&["press", "ctrl+Home"]);
    assert_eq!(session.rows().len(), 1);
    session.rn(&["type", "2026-03-29 02:30 Belgrade to UTC"]);
    assert!(session.rn(&["footer"]).0.contains("nonexistent"));
    session.rn(&["press", "Return"]);
    session.rn(&["type", query]);
    session.wait_titles("timezone results", |rows| rows == expected);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    let paste = session
        .command("wl-paste")
        .arg("--no-newline")
        .output()
        .unwrap();
    assert_eq!(paste.stdout, expected[1].as_bytes());
}

#[test]
fn bash_requires_activation_and_streams_output() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let query = "! touch ran && printf '%s' \"$((4+5))\" | tr 9 X";
    session.rn(&["open", "root", ""]);
    session.rn(&["type", query]);
    session.rn(&["query", "root", query]);
    assert!(!session.path("home/ran").exists());
    session.rn(&["press", "Return"]);
    session.wait_titles("bash output", |rows| rows == ["X"]);
    assert!(session.path("home/ran").exists());
    for _ in 0..100 {
        if session.rn(&["footer"]).0.contains("Done") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    session.rn(&["press", "ctrl+c"]);
    let paste = session
        .command("wl-paste")
        .arg("--no-newline")
        .output()
        .unwrap();
    assert_eq!(paste.stdout, b"X");
    session.rn(&["open", "root", "! touch silent"]);
    session.rn(&["press", "ctrl+Return"]);
    for _ in 0..100 {
        if session.path("home/silent").exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("silent command did not run");
}

fn installed(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

/// A session whose login shell is fish, with `commands` in its history; none
/// without fish, which runs those picked.
fn session_with_history(commands: &[&str]) -> Option<Session> {
    if !installed("fish") {
        eprintln!("skipped: fish is not installed");
        return None;
    }
    let mut session = Session::try_start()?;
    session.set_env("SHELL", "/usr/bin/fish");
    let dir = session.path("data/fish");
    std::fs::create_dir_all(&dir).unwrap();
    let entry = |c: &&str| format!("- cmd: {c}\n  when: 1700000000\n");
    let text: String = commands.iter().map(entry).collect();
    std::fs::write(dir.join("fish_history"), text).unwrap();
    Some(session)
}

#[test]
fn ctrl_r_searches_the_shells_history_and_fills_the_field() {
    let history = [
        "date > old",
        "echo one",
        "date > new",
        "for i in 1\\n  echo $i\\nend",
    ];
    let Some(session) = session_with_history(&history) else {
        return;
    };
    // Only for a command.
    session.rn(&["open", "root", ""]);
    session.rn(&["type", "!"]);
    assert!(session.rn(&["footer"]).0.contains("History"));
    session.rn(&["press", "ctrl+r"]);
    session.wait_titles("history", |t| {
        t == [
            "for i in 1 ↵   echo $i ↵ end",
            "date > new",
            "echo one",
            "date > old",
        ]
    });
    // Escape goes back to the command typed.
    session.rn(&["type", "! date > old"]);
    session.rn(&["press", "ctrl+r"]);
    session.wait_titles("search", |t| t == ["date > old"]);
    session.rn(&["press", "Escape"]);
    session.wait_titles("back", |t| t == ["date > old"]);
    assert!(session.rn(&["footer"]).0.contains("History"));
    // The list follows the field.
    session.rn(&["press", "ctrl+r"]);
    session.rn(&["press", "ctrl+w"]);
    session.wait_titles("again", |t| t == ["date > new", "date > old"]);
    // Again: the next one. Return only fills the field; the next runs it.
    session.rn(&["press", "ctrl+r"]);
    session.rn(&["press", "Return"]);
    session.wait_titles("filled", |t| t == ["date > old"]);
    assert!(!session.path("home/old").exists());
    session.rn(&["press", "Return"]);
    wait_file(&session, "old");
    assert!(!session.path("home/new").exists());
}

#[test]
fn commands_run_in_the_shell_set_with_its_config() {
    let Some(session) = Session::try_start() else {
        return;
    };
    let config = session.path("config/rn/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    // Each shell's own config, syntax and way to tell itself.
    let greet = "alias greet='echo hello'\n";
    std::fs::create_dir_all(session.path("config/fish")).unwrap();
    let fish = format!("if status is-interactive\n{greet}end\n");
    std::fs::write(session.path("config/fish/config.fish"), fish).unwrap();
    std::fs::write(session.path("home/.bashrc"), greet).unwrap();
    std::fs::write(session.path("home/.zshrc"), greet).unwrap();
    session.rn(&["toggle"]);
    for (shell, name, line) in [
        (
            "fish",
            "fish",
            "greet; set v $FISH_VERSION; string length -q $v; and echo ok",
        ),
        ("bash", "Bash", "greet; echo ${BASH_VERSION:+ok}"),
        ("zsh", "Zsh", "greet; echo ${ZSH_VERSION:+ok}"),
    ] {
        if !installed(shell) {
            eprintln!("skipped: {shell} is not installed");
            continue;
        }
        std::fs::write(&config, format!("[shell]\nprogram = \"{shell}\"\n")).unwrap();
        session.rn(&["reload"]);
        session.rn(&["open", "root", &format!("! {line}")]);
        assert_eq!(session.rows()[0][1], format!("{name} · Home directory"));
        session.rn(&["press", "Return"]);
        session.wait_titles(shell, |t| t == ["hello", "ok"]);
        // The next one waits for its end, which comes after its output.
        wait_done(&session);
        // What is typed over the output runs in it too.
        session.rn(&["type", "greet"]);
        session.rn(&["press", "Return"]);
        session.wait_titles("the next command", |t| t == ["hello"]);

        let off = format!("[shell]\nprogram = \"{shell}\"\nconfig = false\n");
        std::fs::write(&config, off).unwrap();
        session.rn(&["reload"]);
        session.rn(&["open", "root", "! greet"]);
        session.rn(&["press", "Return"]);
        session.wait_titles("no config", |t| {
            t.iter()
                .any(|l| l.contains("not found") || l.contains("Unknown command"))
        });
    }
}

#[test]
fn a_command_typed_is_completed_from_the_history() {
    let Some(session) = session_with_history(&["echo first", "echo second"]) else {
        return;
    };
    session.rn(&["open", "root", ""]);
    session.rn(&["type", "! ech"]);
    // The history is read in the background.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while session.rn(&["press", "Right"]).0.contains("does nothing") {
        assert!(std::time::Instant::now() < deadline, "nothing suggested");
        std::thread::sleep(Duration::from_millis(20));
    }
    session.wait_titles("completed", |t| t == ["echo second"]);

    // Not outside `!`, nor with the history off.
    session.rn(&["type", "ech"]);
    assert!(session.rn(&["press", "Right"]).0.contains("does nothing"));
    let config = session.path("config/rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[shell]\nhistory = false\n").unwrap();
    session.rn(&["reload"]);
    session.rn(&["type", "! ech"]);
    session.rn(&["press", "ctrl+r"]);
    assert!(session.rn(&["footer"]).0.contains("history is off"));
    assert!(session.rn(&["press", "Right"]).0.contains("does nothing"));
}

/// Writes `[shell]` with `settings` and reloads the config.
fn set_shell(session: &Session, settings: &str) {
    let dir = session.path("config/rn");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), format!("[shell]\n{settings}\n")).unwrap();
    session.rn(&["reload"]);
}

/// Whether Right takes a suggestion, once the history had time to arrive.
fn suggests(session: &Session) -> bool {
    std::thread::sleep(Duration::from_millis(300));
    !session.rn(&["press", "Right"]).0.contains("does nothing")
}

/// Makes the history a pipe, so that reading it waits for `end_read`.
fn hold_history(session: &Session) -> std::path::PathBuf {
    let file = session.path("data/fish/fish_history");
    std::fs::remove_file(&file).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&file).status();
    assert!(made.unwrap().success());
    file
}

#[test]
fn a_history_turned_off_is_gone_at_once() {
    let Some(session) = session_with_history(&["echo first"]) else {
        return;
    };
    // Over a command's output.
    session.rn(&["open", "root", "! echo one"]);
    session.rn(&["press", "Return"]);
    session.wait_titles("output", |t| t == ["one"]);
    session.rn(&["type", "echo f"]);
    std::thread::sleep(Duration::from_millis(300));
    set_shell(&session, "history = false");
    assert!(!suggests(&session), "after it was suggested");

    // While it is still read.
    let pipe = hold_history(&session);
    set_shell(&session, "history = true");
    session.rn(&["open", "root", "! ech"]);
    set_shell(&session, "history = false");
    std::fs::write(&pipe, "- cmd: echo first\n").unwrap();
    assert!(!suggests(&session), "from a read under way");
}

#[test]
fn a_history_still_read_when_hidden_is_read_again() {
    let Some(session) = session_with_history(&["echo old"]) else {
        return;
    };
    let pipe = hold_history(&session);
    session.rn(&["open", "root", "! ech"]);
    session.rn(&["toggle", "root"]);
    let held = pipe.with_extension("held");
    std::fs::rename(&pipe, &held).unwrap();
    std::fs::write(&pipe, "- cmd: echo new\n").unwrap();
    session.rn(&["open", "root", "! ech"]);
    assert!(suggests(&session), "the new history is read");
    // The first read ends only now, and changes nothing.
    std::fs::write(&held, "- cmd: echo old\n").unwrap();
    session.wait_titles("the new one", |t| t == ["echo new"]);
    session.rn(&["press", "ctrl+w"]);
    assert!(suggests(&session));
    session.wait_titles("still the new one", |t| t == ["echo new"]);

    // Nor does a reload read it ahead while hidden.
    session.rn(&["open", "root", "! ech"]);
    session.rn(&["toggle", "root"]);
    set_shell(&session, "config = false");
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(&pipe, "- cmd: echo newest\n").unwrap();
    session.rn(&["open", "root", "! ech"]);
    assert!(suggests(&session));
    session.wait_titles("what was added", |t| t == ["echo newest"]);
}

#[test]
fn ctrl_r_goes_on_through_a_reload_and_a_replaced_text() {
    let Some(session) = session_with_history(&["echo first > ran", "echo second > ran"]) else {
        return;
    };
    session.rn(&["open", "root", "! echo"]);
    session.rn(&["press", "ctrl+r"]);
    session.wait_titles("history", |t| t.len() == 2);
    set_shell(&session, "config = false");
    session.wait_titles("after a reload", |t| t.len() == 2);

    // Return still only fills the field.
    session.rn(&["type", "! echo first"]);
    session.wait_titles("replaced", |t| t == ["echo first > ran"]);
    session.rn(&["press", "Return"]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!session.path("home/ran").exists(), "it ran");

    // Turned off, there is nothing to go on with.
    session.rn(&["press", "ctrl+r"]);
    set_shell(&session, "history = false");
    session.wait_titles("off", |t| t == ["echo first > ran"]);
    assert!(session.rows()[0][1].contains("Home directory"));
}

#[test]
fn contextual_file_actions_keep_selection_and_pass_literal_path() {
    let Some(session) = session_with_files(&["selected a.txt", "selected b.txt"]) else {
        return;
    };
    add_script(
        &session,
        "inspect",
        r#"#!/bin/sh
# @action file
# @title Inspect path
test "$1" = "$RN_PATH" && printf %s "$RN_PATH" > "$HOME/result"
"#,
    );
    session.rn(&["open", "files", "selected"]);
    wait_for_index(&session);
    let titles = session.wait_titles("files", |t| t.len() == 2);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "alt+Return"]);
    session.wait_titles("file actions", |t| {
        t.last().is_some_and(|s| s == "Inspect path")
    });
    // Held down, the key that opened the menu picks nothing in it.
    session.rn(&["press", "alt+Return"]);
    assert_eq!(session.rows().last().unwrap()[0], "Inspect path");
    session.rn(&["press", "Escape"]);
    assert!(session.rows()[1][2].starts_with('*'));
    session.rn(&["press", "alt+Return"]);
    for _ in 1..session.rows().len() {
        session.rn(&["press", "Down"]);
    }
    session.rn(&["press", "Return"]);
    assert_eq!(
        wait_file(&session, "result"),
        session.path("home").join(&titles[1]).to_string_lossy()
    );
}

#[test]
fn colors_show_three_copyable_formats() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "calc", "#ff5733"]);
    session.wait_titles("color formats", |rows| {
        rows == ["rgb(255, 87, 51)", "hsl(11, 100%, 60%)", "#FF5733"]
    });
    session.rn(&["press", "Down"]);
    session.rn(&["press", "Return"]);
    let paste = session
        .command("wl-paste")
        .arg("--no-newline")
        .output()
        .unwrap();
    assert_eq!(paste.stdout, b"hsl(11, 100%, 60%)");
}

#[test]
fn a_bash_command_goes_on_past_the_lines_shown() {
    let Some(session) = Session::try_start() else {
        return;
    };
    session.rn(&["open", "root", "! seq 100000; touch finished; exit 3"]);
    session.rn(&["press", "Return"]);
    let status = "Cut at 2000 lines · Exit code 3";
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !session.rn(&["footer"]).0.contains(status) {
        let footer = session.rn(&["footer"]).0;
        assert!(std::time::Instant::now() < deadline, "{footer}");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(session.path("home/finished").exists());
    assert_eq!(session.rows().len(), 2000);
}

#[test]
fn ctrl_c_in_a_field_leaves_the_output_alone() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "greet",
        "#!/bin/sh\n# @mode output\n# @arg who \"Who\" world\necho \"hello $RN_ARG_who\"\n",
    );
    session.rn(&["run", "greet"]);
    session.wait_titles("greeting", |t| t == ["hello world"]);
    for _ in 0..100 {
        if session.rn(&["footer"]).0.contains("Done") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Tab selects the field's text, which GTK then copies itself.
    session.rn(&["press", "Tab"]);
    let reply = session.rn(&["press", "ctrl+c"]).0;
    assert!(reply.contains("does nothing here"), "{reply:?}");
    assert_eq!(session.rows().len(), 1, "still shown");
}

#[test]
fn an_example_script_opens_a_terminal_that_outlives_its_timeout() {
    use std::os::unix::fs::PermissionsExt;
    let Some(mut session) = Session::try_start() else {
        return;
    };
    let home = session.path("home");
    let term = home.join("term");
    std::fs::write(
        &term,
        "#!/bin/sh\nsleep 2.5\necho \"$*\" > \"$HOME/connected\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&term, std::fs::Permissions::from_mode(0o755)).unwrap();
    session.set_env("TERMINAL", &term.to_string_lossy());
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/config"), "Host box\n").unwrap();
    let script = include_str!("../examples/scripts/ssh-hosts");
    let script = script.replacen("# @mode list", "# @mode list\n# @timeout 1", 1);
    add_script(&session, "ssh-hosts", &script);
    session.rn(&["run", "ssh-hosts"]);
    session.wait_titles("hosts", |t| t == ["box"]);
    session.rn(&["press", "Return"]);
    assert_eq!(wait_file(&session, "connected"), "-e ssh -- box\n");
}

#[test]
fn projects_opens_terminal_in_repo_or_editor_with_control() {
    use std::os::unix::fs::PermissionsExt;
    let Some(mut session) = Session::try_start() else {
        return;
    };
    let repo = session.path("home/Projects/My repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let term = session.path("home/term");
    let editor = session.path("home/editor");
    for (path, body) in [
        (
            &term,
            r#"echo "$PWD|$1|$(env | grep -c ^RN_)" > "$HOME/terminal-result""#,
        ),
        (&editor, r#"echo "$#|$1" > "$HOME/editor-result""#),
    ] {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    session.set_env("RN_EDITOR", &editor.to_string_lossy());
    add_script(
        &session,
        "projects",
        include_str!("../examples/scripts/projects"),
    );
    std::fs::write(
        session.path("config/rn/config.toml"),
        format!("[files]\nterminal = \"{} --hold\"\n", term.display()),
    )
    .unwrap();
    for key in ["Return", "ctrl+Return"] {
        session.rn(&["run", "projects"]);
        session.wait_titles("projects", |t| t == ["My repo"]);
        session.rn(&["press", key]);
        if key == "Return" {
            assert_eq!(
                wait_file(&session, "terminal-result"),
                format!("{}|--hold|0\n", repo.display())
            );
        } else {
            assert_eq!(
                wait_file(&session, "editor-result"),
                format!("1|{}\n", repo.display())
            );
        }
    }
}

#[test]
fn calendar_offsets_show_target_time_beside_the_live_clock() {
    let Some(mut session) = Session::try_start() else {
        return;
    };
    session.set_env("TZ", "UTC");
    let config = session.path("config/rn");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[footer]\ntime_format = \"%H:%M\"\ndate_format = \"%F\"\n",
    )
    .unwrap();
    for (query, minutes) in [("in 5h", 300), ("90 minutes ago", -90), ("in 25h", 1500)] {
        let before = chrono::Utc::now();
        session.rn(&["open", "calendar", query]);
        let footer = session.rn(&["footer"]).0;
        let after = chrono::Utc::now();
        let mut parts = footer.split('\t');
        let clock = parts.next().unwrap();
        assert_eq!(parts.next(), Some(""), "{footer}");
        assert!(parts.next().unwrap().contains("Copy date"));
        let rows = session.rows();
        let selection = format!("{} {}", rows[0][0], rows[0][1]);
        let offset = chrono::TimeDelta::minutes(minutes);
        assert!(
            [before, after]
                .iter()
                .any(|t| clock.starts_with(&t.format("%R").to_string())),
            "{footer}"
        );
        assert!(
            [before, after]
                .iter()
                .any(|t| selection == (*t + offset).format("%F %R").to_string()),
            "{selection}"
        );
    }
    session.rn(&["press", "ctrl+Home"]);
    let footer = session.rn(&["footer"]).0;
    assert_eq!(footer.split('\t').nth(1), Some(""));
}

#[test]
fn quick_timer_lists_and_selects_individual_timers() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(&session, "timer", include_str!("../examples/scripts/timer"));
    add_script(
        &session,
        "timers",
        r#"#!/bin/sh
# @mode list
# @countdown yes
if [ "$RN_PHASE" = select ]; then echo "$2" > "$HOME/picked"; exit; fi
now=$(date +%s)
printf '%s\tActive 5m\tFirst\t\tunit1\n' "$((now + 2))"
printf '%s\tActive 5m\tSecond\t\tunit2\n' "$((now + 300))"
"#,
    );
    std::fs::write(
        session.path("config/rn/config.toml"),
        include_str!("../examples/timers.toml"),
    )
    .unwrap();
    session.rn(&["quick", "timer"]);
    let rows = session.wait_titles("timer", |t| t.len() == 5);
    assert_eq!(
        rows,
        [
            "5 minutes",
            "Pomodoro (25 minutes)",
            "Custom timer",
            "Active 5m",
            "Active 5m"
        ]
    );
    session.rn(&["type", "active"]);
    session.wait_titles("active", |t| t.len() == 2);
    session.rn(&["press", "Down"]);
    let before = session.rows()[1][2].clone();
    assert!(before.starts_with('*') && before.contains(':'));
    session.wait_titles("first timer expired", |t| t.len() == 1);
    let remaining = &session.rows()[0];
    assert_eq!(remaining[1], "Second");
    assert!(remaining[2].starts_with('*') && remaining[2] < before);
    assert!(session.rn(&["footer"]).0.contains("Cancel timer Ctrl+C"));
    session.rn(&["press", "Return"]);
    assert!(!session.path("home/picked").exists());
    session.rn(&["press", "ctrl+c"]);
    assert_eq!(wait_file(&session, "picked"), "unit2\n");
    session.wait_titles("cancelled", |t| t.is_empty());
    assert_eq!(session.rn(&["type", ""]).0, "");
    session.wait_titles("still in Timer", |t| t.len() == 3 && t[0] == "5 minutes");
}

/// The titles of the selected rows: one, or none in an empty list.
fn selected_titles(session: &Session) -> Vec<String> {
    let rows = session.rows();
    let selected = rows.iter().filter(|row| row[2].starts_with('*'));
    selected.map(|row| row[0].clone()).collect()
}

#[test]
fn a_timer_ending_under_the_selection_does_not_pass_keys_to_another() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "timers",
        r#"#!/bin/sh
# @mode list
# @countdown yes
if [ "$RN_PHASE" = select ]; then echo "$2" > "$HOME/picked"; exit; fi
now=$(date +%s)
echo "$((now + 3))" > "$HOME/deadline"
printf '%s\tFirst\t\t\tunit1\n' "$((now + 300))"
printf '%s\tSecond\t\t\tunit2\n' "$((now + 3))"
printf '%s\tThird\t\t\tunit3\n' "$((now + 300))"
"#,
    );
    session.rn(&["run", "timers"]);
    session.wait_titles("timers", |t| t.len() == 3);
    session.rn(&["press", "Down"]);
    assert_eq!(selected_titles(&session), ["Second"]);
    session.wait_titles("second expired", |t| t == ["First", "Third"]);
    session.rn(&["press", "ctrl+c"]);
    // Only a press known to be within the grace period says anything.
    let deadline: u64 = wait_file(&session, "deadline").trim().parse().unwrap();
    let since = std::time::UNIX_EPOCH + Duration::from_secs(deadline);
    let in_time = since.elapsed().unwrap() < Duration::from_millis(450);
    assert_eq!(selected_titles(&session), ["Third"]);
    std::thread::sleep(Duration::from_millis(600));
    if in_time {
        assert!(!session.path("home/picked").exists());
        session.rn(&["press", "ctrl+c"]);
    }
    assert_eq!(wait_file(&session, "picked"), "unit3\n");
}

#[test]
fn a_slow_cancel_runs_once_and_reaches_a_reopened_menu() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "timers",
        r#"#!/bin/sh
# @mode list
# @countdown yes
if [ "$RN_PHASE" = select ]; then
    echo "$2" >> "$HOME/picked"
    while [ ! -e "$HOME/go" ]; do sleep 0.05; done
    exit
fi
now=$(date +%s)
printf '%s\tFirst\t\t\tunit1\n' "$((now + 300))"
printf '%s\tSecond\t\t\tunit2\n' "$((now + 300))"
"#,
    );
    std::fs::write(
        session.path("config/rn/config.toml"),
        "[quick.timer]\nlist = \"timers\"\n\n[[quick.timer.actions]]\nkey = \"5\"\n\
         title = \"5 minutes\"\ncommand = \"true\"\n",
    )
    .unwrap();
    session.rn(&["quick", "timer"]);
    session.wait_titles("timer", |t| t.len() == 3);
    session.rn(&["press", "Down"]);
    session.rn(&["press", "ctrl+c"]);
    assert_eq!(wait_file(&session, "picked"), "unit1\n");
    session.rn(&["press", "ctrl+c"]);
    session.rn(&["quick", "timer"]);
    session.rn(&["quick", "timer"]);
    session.wait_titles("reopened", |t| t.len() == 3);
    std::fs::write(session.path("home/go"), "").unwrap();
    session.wait_titles("cancelled", |t| t == ["5 minutes", "Second"]);
    assert_eq!(wait_file(&session, "picked"), "unit1\n");
}

#[test]
fn late_rows_of_a_quick_menu_keep_the_selected_action() {
    let Some(session) = Session::try_start() else {
        return;
    };
    add_script(
        &session,
        "projects",
        "#!/bin/sh\n# @mode list\n\
         while [ ! -e \"$HOME/go\" ]; do sleep 0.05; done\necho fire\n",
    );
    std::fs::write(
        session.path("config/rn/config.toml"),
        "[quick.work]\nlist = \"projects\"\n\n[[quick.work.actions]]\nkey = \"f\"\n\
         title = \"Campfire\"\ncommand = \"true\"\n",
    )
    .unwrap();
    session.rn(&["quick", "work"]);
    session.wait_titles("work", |t| t == ["Campfire"]);
    session.rn(&["type", "fire"]);
    session.wait_titles("filtered", |t| t == ["Campfire"]);
    std::fs::write(session.path("home/go"), "").unwrap();
    session.wait_titles("late row first", |t| t == ["fire", "Campfire"]);
    assert_eq!(selected_titles(&session), ["Campfire"]);
}
