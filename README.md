# rn

A small launcher for sway: one window, one search field, one list. Written in
Rust on GTK4 and `gtk4-layer-shell`, with no extension runtime.

The goal is to cover what a launcher like vicinae is used for day to day
(applications, files, live text search, clipboard history, calculator and
conversions, weather, web search, AI chat and custom scripts) in about
100 MB of memory, with view prefixes typed straight into the field (`f:`,
`c:`, `=`) and a read-only API for other programs.

## Status

Early, but usable for apps, files, clipboard history and calculations:

- **Apps** from desktop entries, with their actions, launched detached.
- **Files**: `rn index` walks your home at idle priority (honouring
  `.gitignore` and skipping caches, `node_modules`, `target` and the like)
  into a flat list of paths; the daemon maps it and searches it on every
  core. 760k paths search in about 8 ms. Re-indexed every 30 minutes.
- **Clipboard history**: text, links, file copies and images, kept in
  SQLite with thumbnails for images. Password-manager copies are skipped.
  A split view lists the history beside a preview of the selected entry and
  its details.
- **Calculator and conversions**, offline: arithmetic, units (`5 ft to cm`),
  bases (`0xff to binary`), percentages, data sizes and temperatures (`25c`
  gives °F and K), with `fend-core`. In root only what looks like a
  calculation becomes a result; `=` evaluates anything. The answer shows as
  a card, the expression on the left and the result on the right. Currency, weather,
  stocks and news come later.
- **Ranking** by match, then by how often and how lately you picked
  something here, and for files when they were last edited and created. A
  better match still wins; among close ones, what you use wins.
- **Debounced search**: file queries wait 80 ms for the next key, and a newer
  key cancels an older search.
- **Compact mode**: the field alone until you type.
- **AI chat** through the AI command-line tools you have installed and
  signed in to, Codex (`codex login`) and Claude Code (`claude`, then
  `/login`): Tab in root, or `ai:`. Replies stream in as Markdown; pick the
  model and reasoning effort beside the input, from either tool.

Measured: 37 MB PSS at start, about 57 MB after use, flat over repeated show
and hide; showing the window or typing a key takes about 1 ms end to end.

The rest (currency, saved AI conversations, the API) is planned in
[DESIGN.md](DESIGN.md), with the build order at its end.

## Building

Needs Rust 1.88 or later, GTK 4.12 or later and `gtk4-layer-shell`, plus
`wl-clipboard` for the clipboard history and `xdg-open` to open files (on
Arch: `pacman -S gtk4 gtk4-layer-shell wl-clipboard xdg-utils`).

```sh
make                  # release build: target/release/rn and rn-daemon
make install          # both to ~/.local/bin; PREFIX=/usr/local, DESTDIR as usual
make test lint        # tests, rustfmt and clippy
```

`make install` restarts a daemon already running, so the new build takes
over at once.

## Usage

```sh
rn                    # show or hide the window on root search
rn toggle clipboard   # show or hide it on a view: apps, files, clipboard
rn open files notes   # show a view with a query typed
rn index              # rebuild the file index now
rn rows               # what the window lists
rn mem                # the daemon's memory
rn quit               # stop the daemon
rn api                # read-only API: JSON requests on stdin (below)
rn query files report # the same search for the shell: title, subtitle, value
```

`rn api` lets other programs read the clipboard history, without the
daemon and without changing anything: JSON request lines on stdin, a reply
line each on stdout. It speaks Slate's clipboard-history protocol
(`hello`, `list`, `get`, `thumbnail`), so Slate's canvas panel uses it as
it is; `search` and `views` search any view as the window does (see
DESIGN.md, Read-only API). `rn query [--json] [--limit N] <view> [text]`
prints the same results as tab-separated rows or JSON lines. `rn api DIR`
reads a data directory other than `$XDG_DATA_HOME/rn`:

```toml
# ~/.config/slate/config.toml
[clipboard_history]
argv = ["rn", "api", "/home/you/.local/share/rn"]
```

In sway, starting the daemon with the session, so the first key press is
instant and the clipboard history is recorded from login (only a running
daemon records it):

```
exec rn-daemon
bindsym $mod+d exec rn toggle
bindsym $mod+Shift+d exec rn toggle apps
bindsym $mod+Ctrl+f exec rn toggle files
bindsym $mod+c exec rn toggle clipboard
```

### Views

| Prefix | View | Lists |
|---|---|---|
| | root | calculations, apps whose name matches, files (from 2 characters), other apps |
| `a:` | Applications | apps; all of them, most used first, before you type |
| `f:` | Files | files and directories |
| `c:` | Clipboard | the history, newest first, with a preview |
| `=` | Calculator | calculations and conversions alone |
| `s:` | Scripts | the scripts in `~/.config/rn/scripts` |
| `w:` | Weather | now, the next 12 hours and 3 days at `[weather] place`; with `places` set, each place's reading first; `w: Paris` for another place |
| `ai:` | Quick AI | a chat with what follows as the question (Tab in root does the same) |
| `web:` | Web search | opens the default engine's search page (DuckDuckGo); `gh:`, `aw:`, `rs:` for GitHub, Arch Wiki, docs.rs |
| `:` | | the views, web search engines and scripts with a prefix |

Type a prefix in root to switch, Backspace on an empty field to go back.
The engines and their prefixes are `[web]` in the config.

### Keys

| Key | Does |
|---|---|
| Up, Down, Ctrl+J, Ctrl+K | move |
| Return | launch, open, copy back the clipboard entry, or copy a result |
| Ctrl+Return | open a file's folder; copy `query = result` (a temperature: the bare number) |
| Shift+Return | a terminal (`[files] terminal`) in a folder, or in a file's folder |
| Ctrl+Shift+C | copy a file's path |
| Ctrl+P | pin or unpin a clipboard entry (pinned ones are never evicted) |
| Delete | remove a clipboard entry (with the cursor at the end of the field) |
| Tab | in root: ask AI what was typed |
| Ctrl+N, Ctrl+M | in the chat: a new chat; the model list |
| Return | in the chat: send; with the input empty, stop the reply |
| Escape | hide |

### Config

`~/.config/rn/config.toml`, every key optional.
[`config.example.toml`](config.example.toml) lists every setting at its
default, with what each does; copy it and change what you need:

```sh
cp config.example.toml ~/.config/rn/config.toml
```

Data lives in `~/.cache/rn/files.idx` (the index), `~/.local/share/rn/`
(clipboard history and the use counts behind the ranking).

## Testing

```sh
make test             # unit tests and end-to-end tests in a headless sway
make perf             # speed and memory against their budgets (release build)
make fuzz             # every fuzz target for FUZZ_TIME seconds (nightly, cargo-fuzz)
```

The end-to-end tests run the real daemon in a private headless sway, with
its own home, clipboard and data directories: they never show a window on
your screen or touch your clipboard. They are skipped when sway is not
installed.

Each performance budget is about three times what was measured when it was
set:

| Check | Measured | Budget |
|---|---|---|
| Show or hide, client included | 1.1 ms | 10 ms |
| A key typed in root or apps | 1.2 ms | 10 ms |
| A key typed in a 2000-entry clipboard history | 1.3 ms | 10 ms |
| File search, 1M paths | 10 ms | 30 ms |
| A key typed into a calculation, worst | 0.3 ms | 1 ms |
| A runaway calculation (`2^100000000`) given up | 100 ms | 150 ms |
| Recording a copy | 0.6 ms | 2 ms |
| Cold start to shown | 70 ms | 300 ms |
| Memory with apps shown | 58 MB | 120 MB |
| Memory growth over 40 show and hide cycles | 0 MB | 4 MB |

## License

Apache License 2.0, see [LICENSE](LICENSE).
