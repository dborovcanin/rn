//! The shell completions, each run by its own shell; one not installed is
//! skipped.

use std::path::{Path, PathBuf};
use std::process::Command;

const RN: &str = env!("CARGO_BIN_EXE_rn");

/// A home with the scripts `greet` and `two words` and the menu `power`.
fn home(name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::temp_dir().join(format!("rn-complete-{}-{name}", std::process::id()));
    let scripts = home.join("rn/scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    for (file, title) in [("greet.sh", "Say: hello"), ("two words.sh", "Two")] {
        let path = scripts.join(file);
        std::fs::write(&path, format!("#!/bin/sh\n# @title {title}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        home.join("rn/config.toml"),
        "[[quick.power]]\ntitle = \"Lock\"\ncommand = \"true\"\n",
    )
    .unwrap();
    home
}

fn run(home: &Path, program: &str, args: &[&str]) -> Option<String> {
    let bin = Path::new(RN).parent().unwrap().display();
    let path = std::env::var("PATH").unwrap_or_default();
    let output = Command::new(program)
        .args(args)
        .env("PATH", format!("{bin}:{path}"))
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .current_dir(home)
        .output();
    match output {
        Ok(output) => {
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.is_empty(), "{program}: {error}");
            Some(String::from_utf8(output.stdout).unwrap())
        }
        Err(_) => {
            eprintln!("skipped: no {program}");
            None
        }
    }
}

fn file(name: &str) -> String {
    format!("{}/assets/completions/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn scripts_and_menus_come_from_the_config() {
    let home = home("rn");
    let complete = |words: &[&str]| run(&home, RN, &[&["complete"], words].concat()).unwrap();
    let scripts = "greet\tSay: hello\ntwo words\tTwo\n";
    let size = "--size\tthe window's size this time, such as 1200x800\n";
    assert_eq!(complete(&["run"]), format!("{scripts}{size}"));
    assert_eq!(complete(&["run", "--size", "900x600"]), scripts);
    assert_eq!(complete(&["quick"]), "power\tLock\n");
    assert!(complete(&["query"]).contains("\nweb\t"));
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn fish_completes() {
    let home = home("fish");
    let complete = |line: &str| {
        let script = format!("source '{}'; complete -C '{line}'", file("rn.fish"));
        run(&home, "fish", &["--no-config", "-c", &script])
    };
    if let Some(found) = complete("rn to") {
        assert_eq!(found, "toggle\tshow or hide it on a view\n");
        assert_eq!(complete("rn run gr").unwrap(), "greet\tSay: hello\n");
        assert!(complete("rn ").unwrap().starts_with("toggle\t"));
        assert_eq!(complete("rn quit ").unwrap(), "");
        assert!(complete("rn run greet ").unwrap().contains("rn/"));
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn bash_completes() {
    let home = home("bash");
    let complete = |words: &str| {
        let script = format!(
            "source '{}'; COMP_WORDS=({words}); COMP_CWORD=$((${{#COMP_WORDS[@]}} - 1)); \
             _rn; printf '%s\\n' \"${{COMPREPLY[@]}}\"",
            file("rn.bash")
        );
        run(&home, "bash", &["--norc", "-c", &script])
    };
    if let Some(found) = complete("rn to") {
        assert_eq!(found, "toggle\n");
        assert_eq!(
            complete("rn run ''").unwrap(),
            "greet\ntwo\\ words\n--size\n"
        );
        assert_eq!(complete("rn query --j").unwrap(), "--json\n");
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn zsh_completes() {
    let home = home("zsh");
    // Stands in for the completion system, which needs a terminal.
    let complete = |words: &str| {
        let script = format!(
            "_describe() {{ print -rl -- $found }}; _files() {{ print files }}; \
             go() {{ local -a words=({words}); local CURRENT=$#words; source '{}' }}; go",
            file("_rn")
        );
        run(&home, "zsh", &["-f", "-c", &script])
    };
    if let Some(found) = complete("rn ''") {
        assert!(found.starts_with("toggle:show or hide it on a view\n"));
        assert_eq!(
            complete("rn run ''").unwrap(),
            "greet:Say: hello\ntwo words:Two\n\
             --size:the window's size this time, such as 1200x800\n"
        );
        assert_eq!(complete("rn run greet ''").unwrap(), "files\n");
    }
    std::fs::remove_dir_all(home).unwrap();
}
