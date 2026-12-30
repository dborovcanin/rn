//! The user's shell, for `!` in root: how it runs a command, and the
//! commands typed in it before, found with Ctrl+R and suggested while
//! typing. Those are only ever read, and by the window alone: a history can
//! hold secrets, so `rn query` and `rn api` do not list it.

use crate::rank::{Item, Ranker};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Commands longer than this, mostly pasted text, are left out.
const LONGEST: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Fish,
    Zsh,
}

impl Shell {
    fn named(name: &str) -> Option<Self> {
        match name {
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            "zsh" => Some(Self::Zsh),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Bash => "Bash",
            Self::Fish => "fish",
            Self::Zsh => "Zsh",
        }
    }

    /// The login shell, from `$SHELL`; Bash when it is another one.
    fn login() -> Self {
        std::env::var("SHELL")
            .ok()
            .and_then(|path| Self::named(path.rsplit('/').next()?))
            .unwrap_or(Self::Bash)
    }

    /// `[shell] program`: "auto" is the login shell, as is a wrong one, with
    /// what is wrong.
    pub fn configured(program: &str) -> (Self, Option<String>) {
        match Self::named(program) {
            Some(shell) => (shell, None),
            None if program == "auto" => (Self::login(), None),
            None => {
                let warning = "is not auto, bash, fish or zsh; auto is used";
                let warning = format!("shell.program = {program:?} {warning}");
                (Self::login(), Some(warning))
            }
        }
    }

    /// The executable, found on `PATH`.
    pub fn program(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Zsh => "zsh",
        }
    }

    /// Whether `path` is that of a command line's run: a shell by its name
    /// alone, where a script has a whole path.
    pub fn runs(path: &Path) -> bool {
        path.to_str().is_some_and(|p| Self::named(p).is_some())
    }

    /// The arguments that run `line`, with `config` as an interactive shell:
    /// only that reads all of the user's config, aliases included.
    pub fn args(self, line: &str, config: bool) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        if config {
            args.push("-i".into());
        }
        args.push("-c".into());
        // For fish `-c` takes the line itself; the others would read one
        // that starts with a dash as options.
        if self != Self::Fish {
            args.push("--".into());
        }
        args.push(line.into());
        args
    }

    /// Where it keeps its history: `$HISTFILE` when the daemon has it.
    fn file(self) -> PathBuf {
        let set = |var| std::env::var_os(var).map(PathBuf::from);
        let home = crate::dirs::expand("~");
        let histfile = || set("HISTFILE").filter(|p| p.is_absolute());
        match self {
            Self::Fish => set("XDG_DATA_HOME")
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"))
                .join("fish/fish_history"),
            Self::Zsh => {
                histfile().unwrap_or_else(|| set("ZDOTDIR").unwrap_or(home).join(".zsh_history"))
            }
            Self::Bash => histfile().unwrap_or_else(|| home.join(".bash_history")),
        }
    }

    /// The commands in its history, newest first, each once; none without
    /// one.
    pub fn read(self) -> Vec<Command> {
        self.parse(&std::fs::read(self.file()).unwrap_or_default())
    }

    fn parse(self, file: &[u8]) -> Vec<Command> {
        let commands = match self {
            Self::Bash => bash(&String::from_utf8_lossy(file)),
            Self::Fish => fish(&String::from_utf8_lossy(file)),
            Self::Zsh => zsh(&String::from_utf8_lossy(&unmetafy(file))),
        };
        let mut seen = HashSet::new();
        commands
            .into_iter()
            .rev()
            .map(|command| command.trim().to_string())
            .filter(|c| !c.is_empty() && c.len() <= LONGEST && seen.insert(c.clone()))
            .map(Command)
            .collect()
    }
}

/// The `stderr` of a run of `program`, without what an interactive Bash adds:
/// that it has no terminal, and "exit" when told to.
pub fn own_words(program: &Path, stderr: &str) -> String {
    let mut lines: Vec<&str> = stderr.lines().collect();
    if program == Path::new(Shell::Bash.program()) {
        lines.pop_if(|last| *last == "exit");
        lines.retain(|line| {
            !line.starts_with("bash: cannot set terminal process group")
                && *line != "bash: no job control in this shell"
        });
    }
    lines.join("\n")
}

/// One a line; with `HISTTIMEFORMAT`, after a line `#<time>`.
fn bash(text: &str) -> Vec<String> {
    let time = |line: &str| {
        line.strip_prefix('#')
            .is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
    };
    text.lines()
        .filter(|l| !time(l))
        .map(String::from)
        .collect()
}

/// `- cmd: <command>`, then indented lines about it. `\n` is a newline and
/// `\\` a backslash.
fn fish(text: &str) -> Vec<String> {
    let unescape = |line: &str| {
        let mut out = String::with_capacity(line.len());
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match (c, chars.as_str().chars().next()) {
                ('\\', Some(next @ ('n' | '\\'))) => {
                    chars.next();
                    out.push(if next == 'n' { '\n' } else { '\\' });
                }
                _ => out.push(c),
            }
        }
        out
    };
    text.lines()
        .filter_map(|line| line.strip_prefix("- cmd: "))
        .map(unescape)
        .collect()
}

/// One a line, a backslash before each newline in it; with
/// `EXTENDED_HISTORY`, after `: <time>:<seconds>;`.
fn zsh(text: &str) -> Vec<String> {
    let command = |line: &str| {
        let extended = line.strip_prefix(": ").and_then(|rest| {
            let (times, command) = rest.split_once(';')?;
            let digits = |b: u8| b.is_ascii_digit() || b == b':';
            times.bytes().all(digits).then(|| command.to_string())
        });
        extended.unwrap_or_else(|| line.to_string())
    };
    let mut commands: Vec<String> = Vec::new();
    let mut goes_on = false;
    for line in text.lines() {
        let (part, more) = match line.strip_suffix('\\') {
            Some(part) => (part, true),
            None => (line, false),
        };
        match commands.last_mut() {
            Some(last) if goes_on => {
                last.push('\n');
                last.push_str(part);
            }
            _ => commands.push(command(part)),
        }
        goes_on = more;
    }
    commands
}

/// Zsh writes some bytes, among them many of UTF-8, as 0x83 and the byte
/// with bit 5 flipped.
fn unmetafy(file: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(file.len());
    let mut bytes = file.iter();
    while let Some(&byte) = bytes.next() {
        match byte {
            0x83 => out.extend(bytes.next().map(|b| b ^ 0x20)),
            _ => out.push(byte),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command(pub String);

impl Item for Command {
    fn name(&self) -> &str {
        &self.0
    }

    fn haystack(&self) -> &str {
        ""
    }
}

/// The best `limit` of `commands` for `query`, the newer first of those that
/// match alike; the newest without one.
pub fn search<'a>(
    ranker: &mut Ranker,
    commands: &'a [Command],
    query: &str,
    limit: usize,
) -> Vec<&'a Command> {
    if query.trim().is_empty() {
        return commands.iter().take(limit).collect();
    }
    let newer = |i: usize| 1.0 - i as f64 / commands.len() as f64;
    let found = ranker.rank_by(commands, query, limit, newer);
    found.into_iter().map(|i| &commands[i]).collect()
}

/// What the newest command starting with `typed` has after it. Not one of
/// several lines, which the field cannot show.
pub fn suggest<'a>(commands: &'a [Command], typed: &str) -> Option<&'a str> {
    if typed.trim().is_empty() {
        return None;
    }
    commands
        .iter()
        .filter(|c| !c.0.contains('\n'))
        .filter_map(|c| c.0.strip_prefix(typed))
        .find(|rest| !rest.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(shell: Shell, file: &[u8]) -> Vec<String> {
        shell.parse(file).into_iter().map(|c| c.0).collect()
    }

    #[test]
    fn bash_history_is_a_line_each_with_or_without_times() {
        let file = b"ls\n#1700000000\ngit status\n#a comment\nls\n\n";
        assert_eq!(parse(Shell::Bash, file), ["ls", "#a comment", "git status"]);
    }

    #[test]
    fn fish_history_is_unescaped() {
        let file = b"- cmd: echo 'a\\\\nb'\n  when: 1700000000\n- cmd: for i in 1\\n  echo $i\\nend\n  when: 1700000001\n  paths:\n    - cmd: x\n";
        assert_eq!(
            parse(Shell::Fish, file),
            ["for i in 1\n  echo $i\nend", "echo 'a\\nb'"]
        );
    }

    #[test]
    fn zsh_history_loses_its_times_and_escapes() {
        // The bytes of "ć" are c4 87, the second one written as 83 a7.
        let file = b": 1700000000:0;echo \xc4\x83\xa7\nplain; ls\n: 1700000001:12;echo a\\\nb\n: not a time;x\n";
        assert_eq!(
            parse(Shell::Zsh, file),
            [": not a time;x", "echo a\nb", "plain; ls", "echo ć"]
        );
    }

    #[test]
    fn search_puts_newer_commands_first_and_suggest_completes() {
        let commands: Vec<Command> = ["git stash", "cargo test", "git status", "git st\nls"]
            .map(|c| Command(c.into()))
            .into();
        let found = |query: &str| -> Vec<String> {
            search(&mut Ranker::default(), &commands, query, 2)
                .into_iter()
                .map(|c| c.0.clone())
                .collect()
        };
        assert_eq!(found(""), ["git stash", "cargo test"]);
        assert_eq!(found("git sta"), ["git stash", "git status"]);
        assert_eq!(found("test"), ["cargo test"]);
        assert_eq!(suggest(&commands, "git st"), Some("ash"));
        assert_eq!(suggest(&commands, "git stat"), Some("us"));
        assert_eq!(suggest(&commands, "git stash"), None);
        assert_eq!(suggest(&commands, ""), None);
    }

    #[test]
    fn the_program_is_a_shell_by_name_or_the_login_shell() {
        assert_eq!(Shell::configured("zsh"), (Shell::Zsh, None));
        assert_eq!(Shell::configured("auto"), (Shell::login(), None));
        let (shell, warning) = Shell::configured("nu");
        assert_eq!(shell, Shell::login());
        assert!(warning.unwrap().contains("\"nu\""));
    }

    #[test]
    fn a_line_is_run_whole_with_the_config_or_without() {
        assert_eq!(Shell::Bash.args("-x y", false), ["-c", "--", "-x y"]);
        assert_eq!(Shell::Zsh.args("ll", true), ["-i", "-c", "--", "ll"]);
        assert_eq!(Shell::Fish.args("ll", true), ["-i", "-c", "ll"]);
        assert!(Shell::runs(Path::new("fish")) && !Shell::runs(Path::new("/usr/bin/fish")));
    }

    #[test]
    fn only_bashs_own_words_are_left_out_of_stderr() {
        let stderr = "bash: cannot set terminal process group (-1): Inappropriate ioctl for device\n\
                      bash: no job control in this shell\nbash: x: command not found\nexit\n";
        assert_eq!(
            own_words(Path::new("bash"), stderr),
            "bash: x: command not found"
        );
        let script = Path::new("/home/me/scripts/bash");
        assert_eq!(own_words(script, stderr), stderr.trim_end());
    }
}
