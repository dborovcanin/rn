//! The user's shell, for `!` in root: how it runs a command, and the
//! commands typed in it before, found with Ctrl+R and suggested while
//! typing. Those are only ever read, and by the window alone: a history can
//! hold secrets, so `rn query` and `rn api` do not list it.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Commands longer than this, mostly pasted text, are left out.
const LONGEST: usize = 2000;
/// At most this many bytes of a history are read, the last ones, and this
/// many commands kept, the newest: they are searched on every key, and must
/// not hold up the window or fill the memory.
const READ: u64 = 4 << 20;
const MOST: usize = 20_000;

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
    pub fn read(self) -> Vec<String> {
        self.read_from(&self.file())
    }

    /// `read` for the history in `path`: the end of a long one.
    pub fn read_from(self, path: &Path) -> Vec<String> {
        end_of(path).map_or_else(|_| Vec::new(), |(text, cut)| self.parse(&text, cut))
    }

    /// The commands in `text`; its first one is incomplete when `cut`.
    fn parse(self, text: &[u8], cut: bool) -> Vec<String> {
        let mut commands = match self {
            Self::Bash => bash(&String::from_utf8_lossy(text), cut),
            Self::Fish => fish(&String::from_utf8_lossy(text)),
            Self::Zsh => zsh(&String::from_utf8_lossy(&unmetafy(text))),
        };
        // `bash` leaves it out itself.
        if cut && self != Self::Bash && !commands.is_empty() {
            commands.remove(0);
        }
        commands.reverse();
        let mut seen = HashSet::new();
        let newest: Vec<bool> = commands
            .iter()
            .map(|c| c.trim())
            .map(|c| {
                let fits = !c.is_empty() && c.len() <= LONGEST && seen.len() < MOST;
                fits && seen.insert(c)
            })
            .collect();
        let mut newest = newest.into_iter();
        commands.retain(|_| newest.next() == Some(true));
        let command = |c: String| match c.trim() {
            trimmed if trimmed.len() == c.len() => c,
            trimmed => trimmed.into(),
        };
        commands.into_iter().map(command).collect()
    }
}

/// The last `READ` bytes of `path`, and whether there are more before them.
fn end_of(path: &Path) -> std::io::Result<(Vec<u8>, bool)> {
    let mut file = std::fs::File::open(path)?;
    let cut = file.metadata()?.len() > READ;
    if cut {
        file.seek(SeekFrom::End(-(READ as i64)))?;
    }
    let mut text = Vec::new();
    file.take(READ).read_to_end(&mut text)?;
    Ok((text, cut))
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

/// One a line. With `HISTTIMEFORMAT` each has a line `#<time>` before it,
/// and all the lines up to the next are its own; without, Bash itself
/// cannot tell the lines of one command from several. A `cut` text starts
/// inside a command, left out: up to the first time, else that line.
fn bash(text: &str, cut: bool) -> Vec<String> {
    let time = |line: &str| {
        line.strip_prefix('#')
            .is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut commands: Vec<String> = Vec::new();
    let mut timed = false;
    let first = if cut {
        text.lines().position(time).unwrap_or(1)
    } else {
        0
    };
    for line in text.lines().skip(first) {
        match commands.last_mut() {
            _ if time(line) => {
                timed = true;
                commands.push(String::new());
            }
            Some(last) if timed => {
                if !last.is_empty() {
                    last.push('\n');
                }
                last.push_str(line);
            }
            _ => commands.push(line.into()),
        }
    }
    commands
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

/// The newest `limit` of `commands` with every word of `query` in them, in
/// any order and case, as a shell's own Ctrl+R finds them. Not ranked as
/// the rest of root is: that takes too long for a key on long commands.
pub fn search<'a>(commands: &'a [String], query: &str, limit: usize) -> Vec<&'a String> {
    let words: Vec<&str> = query.split_whitespace().collect();
    commands
        .iter()
        .filter(|c| words.iter().all(|word| contains(c, word)))
        .take(limit)
        .collect()
}

/// Whether `word`, not empty, is in `text` in any case of its ASCII letters.
fn contains(text: &str, word: &str) -> bool {
    let (text, word) = (text.as_bytes(), word.as_bytes());
    let (lower, upper) = (word[0].to_ascii_lowercase(), word[0].to_ascii_uppercase());
    memchr::memchr2_iter(lower, upper, text).any(|at| {
        text.get(at..at + word.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(word))
    })
}

/// What the newest command starting with `typed` has after it. Not one of
/// several lines, which the field cannot show.
pub fn suggest<'a>(commands: &'a [String], typed: &str) -> Option<&'a str> {
    if typed.trim().is_empty() {
        return None;
    }
    commands
        .iter()
        .filter(|c| !c.contains('\n'))
        .filter_map(|c| c.strip_prefix(typed))
        .find(|rest| !rest.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(shell: Shell, file: &[u8]) -> Vec<String> {
        shell.parse(file, false)
    }

    #[test]
    fn bash_history_is_a_line_each_or_what_follows_each_time() {
        let file = b"ls\ngit status\n#a comment\nls\n\n";
        assert_eq!(parse(Shell::Bash, file), ["ls", "#a comment", "git status"]);
        let file = b"ls\npwd\n#1700000000\nif x; then\n  y\nfi\n#1700000001\nls\n";
        assert_eq!(
            parse(Shell::Bash, file),
            ["ls", "if x; then\n  y\nfi", "pwd"]
        );
    }

    #[test]
    fn a_long_history_is_read_from_its_end() {
        let path = std::env::temp_dir().join(format!("rn-history-{}", std::process::id()));
        // More bytes than are read, in commands of two lines.
        let entry = |i: usize| format!(": 1700000000:0;echo {i} {}\\\nend {i}\n", "x".repeat(900));
        let all: String = (0..6000).map(entry).collect();
        std::fs::write(&path, &all).unwrap();
        let found = Shell::Zsh.read_from(&path);
        assert!(all.len() as u64 > READ && found.len() > 4000 && found.len() < 6000);
        assert!(found[0].starts_with("echo 5999 "));
        // None is the rest of a command cut in two.
        assert!(
            found
                .iter()
                .all(|c| c.starts_with("echo ") && c.contains("\nend "))
        );

        // Nor is any line of one longer than what is read.
        let lines = "echo inside\n".repeat(READ as usize / 10);
        let all =
            format!("#1700000000\nif x; then\n{lines}fi\n#1700000001\npwd\n#1700000002\nls\n");
        std::fs::write(&path, all).unwrap();
        assert_eq!(Shell::Bash.read_from(&path), ["ls", "pwd"]);

        let many: String = (0..MOST + 10).map(|i| format!("echo {i}\n")).collect();
        std::fs::write(&path, many).unwrap();
        let found = Shell::Bash.read_from(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(found.len(), MOST);
        assert_eq!(found[MOST - 1], "echo 10");
        assert!(Shell::Bash.read_from(&path).is_empty());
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
        let commands =
            ["git stash", "cargo test", "git status Šuma", "git st\nls"].map(String::from);
        let found = |query: &str| search(&commands, query, 2);
        assert_eq!(found(""), ["git stash", "cargo test"]);
        assert_eq!(found("STA git"), ["git stash", "git status Šuma"]);
        assert_eq!(found("Šuma"), ["git status Šuma"]);
        assert_eq!(found("test"), ["cargo test"]);
        assert!(found("gst").is_empty());
        assert_eq!(suggest(&commands, "git st"), Some("ash"));
        assert_eq!(suggest(&commands, "git stat"), Some("us Šuma"));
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
