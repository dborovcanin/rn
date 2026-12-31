<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo.svg">
    <img src="assets/logo-light.svg" alt="rn" width="240">
  </picture>
</p>

# rn

[![CI](https://github.com/dborovcanin/rn/actions/workflows/ci.yml/badge.svg)](https://github.com/dborovcanin/rn/actions/workflows/ci.yml)

A small launcher for sway: one window, one search field, one list. Written in
Rust on GTK4 and `gtk4-layer-shell`, with no extension runtime.

<p align="center"><img src="assets/demo.gif" alt="rn searching apps and files, converting feet to centimeters, and finding an emoji" width="640"></p>

The goal is to cover what a launcher like vicinae is used for day to day
(applications, files, live text search, clipboard history, calculator and
conversions, weather, translation, emoji, web search, AI chat and custom scripts) in about
100 MB of memory, with view prefixes typed straight into the field (`f:`,
`c:`, `=`) and a read-only API for other programs.

## Status

Usable day to day:

- **Apps** from desktop entries, with their actions, launched detached.
  rn watches application directories and rescans in the background 500 ms
  after the last change. `rn reload` also requests a rescan.
- **Files**: `rn index` walks the directories in `[files] dirs` (your home
  by default) at idle priority, honouring `.gitignore` and skipping caches,
  `node_modules`, `target`, the names and paths in `[files] exclude` and the
  like, into a flat list, each folder with its files; the daemon maps it and searches it on
  every core. 760k paths search in about 8 ms. Re-indexed every 30 minutes.
  With an empty query, Files lists files and folders picked in rn, newest first.
  Beside the list, Files shows the selected picture, the start of a text, or
  the type's icon, above the name, path, type, size and last change. A
  folder's size on disk is counted in the background while it is selected.
  Return opens a file and Ctrl+Return opens its folder. Shift+Return runs
  the selected program directly when **Actions** lists **Run**. This includes
  executable ELF files and executables in `PATH` without a matching desktop
  entry. For other files and folders, Shift+Return opens a terminal.
  Alt+Return → **Open terminal** works for programs too.
- **Clipboard history**: text, links, file copies and images, kept in
  SQLite with thumbnails for images. Password-manager copies are skipped.
  A split view lists the history beside a preview of the selected entry and
  its details. Pin entries to keep them.
- **Calculator and conversions**, offline: arithmetic, units (`5 ft to cm`),
  bases (`0xff to binary`), percentages, data sizes and temperatures (`25c`
  gives °F and K), with `fend-core`. Currencies (`100 usd in eur`) convert
  with the rates a script keeps in `~/.cache/rn/rates` (see Scripts), rounded
  to cents. A conversion names both sides: `Euro` to `US Dollar`. In
  root only what looks like a calculation becomes a result; `=` evaluates
  anything.
  Color inputs such as `#ff5733`, `#f00`, `rgb(255, 87, 51)` and
  `hsl(11, 100%, 60%)` show a swatch and three copyable formats.
- **Shell commands** from root with `! command`, in your login shell or the
  one you set, with its aliases and functions. Return runs the command and
  displays its output, Ctrl+Return runs silently and Shift+Return opens a
  terminal. Your shell's history completes what you type, and Ctrl+R
  searches it.
- **Weather** from Open-Meteo, no key needed, for the places you list by
  name or coordinates: the first, home, by the clock and as a Weather row
  in root, ranked with the apps by match and use. Open
  `w:` for the next hours and days, every
  listed place, or any other.
  Fetched every 15 minutes in the background and cached.
- **Translation** by Google Translate, no key needed: `l: good morning` shows
  the text in each of `[translate] languages` but its own, and
  `l: good morning to German` in that one language, by name or code. The
  language you type in is detected. Return copies the translation, also right
  after typing. The text is sent to Google when you pause typing.
- **Calendar**: `cal:` opens an offline month grid. Below the grid, the
  selected date sits beside a live clock showing local time. Enter a date in your
  configured format, `YYYY-MM`, `YYYY-MM-DD`, `31 dec`, or `31.12.`. Relative
  inputs include `tomorrow`, `friday`, `next friday`, `in 3w`, `in 5d`, `in 10h`,
  and `3 days ago`. For hour and
  minute offsets, the grid selects the resulting date and the calendar
  clock highlights the calculated time in the accent color. At 17:54, `in 5h` shows 22:54
  while the clock at the left of the footer still shows 17:54. Click a date to
  select it or use the arrow keys with the field empty. Page Up and Page Down change the
  month, Shift changes the year, Ctrl+C copies the selected ISO date, and
  Enter opens the day (see Planner). In the date below the grid, click the day,
  the month or the year to see the one before and after it, and go there with a
  click, Up and Down or the mouse wheel, which also works without the click.
  What you type goes to the search field.
  Click Today or press Ctrl+Home to return to today.
  Date arithmetic such as `today + 30 days` or `2024-03-31 - 1 month` selects
  the resulting date. `week 42` selects Monday of that ISO week in the current
  ISO week-year. Other queries show results instead of the grid. Use Up and
  Down to select a result and Enter to copy it. The same queries work in
  `rn query calendar`.

  | After `cal:` | Result |
  | --- | --- |
  | `now`, `now + 45m` | Local time at query time, including seconds |
  | `14:30 + 2h`, `11:45pm - 15 minutes` | Local time after an elapsed offset |
  | `2027-01-01 - today`, `days until 2027-01-01` | Signed day count |
  | `now in Tokyo`, `15:00 Belgrade to Tokyo` | Converted date and time |
  | `2026-07-01 10am New York to Europe/Belgrade` | Conversion on a specific date |
  | `3pm GMT to CET`, `now in UTC+5:30` | Conversion between fixed offsets |
  | `now to unix`, `2027-01-01 UTC to unix` | Unix seconds |
  | `1700000000`, `1700000000123`, `0 to date`, `123 ms to date` | UTC and local time |

  Root answers the conversions too, when the query names both a time and a
  target: `3pm GMT to CET`, `now in Tokyo`, `now to unix`, `0 to date`. It
  shows one card, the target time (local time for `to date`) with both zones
  and their UTC offsets, and Return copies the time as shown. Times have AM or
  PM (`9:00 PM`) however the source is written; the date is there when the query
  names one or the day differs between the two. `cal:` lists them in 24-hour
  format.

  Standalone time results show the date and UTC offset below the time.
  Return copies just the time in 24-hour format. The result stays fixed
  while you select it. Use spaces around `+` and `-`.

  Conversions use the system timezone database offline. Use an IANA zone,
  a city, an abbreviation such as `GMT`, `CET`, `EST` or `JST`, an offset such
  as `UTC+2`, `UTC` or `local`. Cities are those of the timezone database,
  others from 50,000 people (`fort worth`, `novi sad`) and a few nicknames
  (`ny`, `la`, `sf`); of several sharing a name it is the largest. Abbreviations are fixed
  offsets: `CET` is UTC+1 all year and `CEST` is UTC+2; use a city to follow
  daylight saving. `CST`, `IST` and `BST` name several zones and are not
  accepted. The source defaults to local time, a missing date to today in the
  source zone, and a date without a clock time to midnight. Repeated or
  skipped times at daylight-saving transitions are rejected. Bare timestamps
  use 10 digits for seconds or 13 for milliseconds. For other lengths use
  `to date` or `ms to date`.
- **Planner**: reminders and notes on the calendar's days, kept by rn. Beside
  the month, `cal:` lists what is on the selected day, then what is overdue and
  to come on others, more of it as you scroll. Each has its day at the end, and below its
  title when it was edited and how its text starts. Days with items have a dot.
  In a narrow window the day's list takes the month's place once you open the
  day. Type what to add, with the day and the time first or last:

  | After `cal:` | Adds |
  | --- | --- |
  | `buy milk` | a note on the selected day |
  | `14:00 call Ana`, `call Ana at 2pm` | a reminder on the selected day; once that time of today has passed, tomorrow |
  | `friday 9am send invoice`, `31 dec party` | the same on another day |
  | `in 20m check the oven` | a reminder in 20 minutes |
  | `every weekday 9:30 standup` | a reminder that repeats |
  | `every month from 2027-01-31 rent` | a repeat with its first day; in shorter months it is on the last one |

  A repeat is `every` with `day`, `weekday`, `week`, `month`, `year` or
  weekdays (`every mon, wed and friday`); others, as `every 2 weeks`, are not
  understood and stay in the title. What the calendar answers itself, such as
  `9am Paris to London`, is no item.

  Press `/`, or type while the list has the focus, to search all items, past and
  done too: the best titles first, then texts, each with what was edited last
  first. A word is found by how it starts, with or without its accents. With
  nothing typed all are listed by when they are due. Escape, or Backspace with nothing
  typed, goes back to the month.

  Return or a click opens an item to edit it. Above its text is when it is:
  Ctrl+D goes there, to type another day, time or repeat, or to leave the time
  out for a note; the footer says how it is understood. The first line of the
  text is the title. Escape saves the item and goes back. For a new one, click
  **+**, press Alt+N, or press Return on a day without items; without a text it
  is not kept. The item under the mouse has buttons to edit and to delete it, in
  place of its time; a right click lists all its actions.

  Below the title the text can be as long as an agenda or notes need. It is
  Markdown, which looks like what it says while you type: headings, bold,
  italic, strikethrough, code, links, quotes, lists and tasks. The markup is
  fainter, and what is around a word, such as `**`, is hidden until the cursor
  is there. Return continues a list and Tab nests its item. `- [ ]` shows as a
  checkbox, which a click ticks off. Of `[text](address)` only the text shows,
  underlined; point at it to see the address, and Ctrl+click opens it, as it
  does an address without a text. A text over 16 KB stays plain.

  Ctrl+F finds in the text, also inside words and whatever the case and the
  accents: every place is marked, and Return or Down goes to the next one,
  Shift+Return or Up to the one before. Escape goes back to the text, with the
  place shown selected.

  `rem:` lists what is overdue, for a week, and what is to come. Type there to
  search, or a text with a time to add it. For a status bar there is
  `rn query --json reminders`.

  A reminder is a notification with buttons to open its day, snooze it or tick
  it off, shown with `notify-send`. `rn-daemon` has to run for it: what was due
  while it did not run, or while the computer slept, is shown when it is back.
  Of a repeat that is only the last one. rn does not wake a sleeping computer.
  How the buttons show is up to the notification service: dunst has them in its
  context menu.
- **Emoji**: `e:` lists every emoji in Unicode 18, by name, with its
  GitHub shortcode. A name, a shortcode (`joy`), a group (`animals`) or the
  emoji itself finds it; Return copies it. The ones you pick come first.
  Skin-tone variants show when the query says `skin` or `tone`
  (`thumbs up dark skin`).
- **Web search**: `web: query` opens DuckDuckGo, and each engine in the
  config has its own prefix (`gh:`, `aw:`, `rs:` by default).
- **AI chat** through the AI command-line tools you have installed and
  signed in to, Codex (`codex login`) and Claude Code (`claude`, then
  `/login`); no API keys. Tab in root, or `ai:`. Replies stream in as
  Markdown; pick the model and reasoning effort beside the input, from
  either tool.
- **Scripts**: any executable in `~/.config/rn/scripts` becomes a row, a
  view with its own prefix, a live search or a background job, described by
  a few comment lines (see Scripts below).
- **Quick actions**: menus of shortcuts to apps, scripts and commands, one
  key each, for a power menu or the apps you start most (see Quick actions
  below).
- **`rn dmenu`**: rows from stdin, the picked one on stdout, for shell menus.
- **A read-only API** (`rn api`, `rn query`) for other programs: the
  clipboard history and every view's search, without changing anything.
- **Ranking** by match, then by how often and how lately you picked
  something here, and for files when they were last edited and created. A
  better match still wins; among close ones, what you use wins. Apps, quick
  action menus, scripts, Weather, Calendar, Emoji and Translate share one ranking
  in root.
- **Compact mode** (the default): the field alone until you type. With
  `[window] compact = false` the window opens full, with what you use most.
  `[views.apps] compact = true` does it for a single view.

Measured: 37 MB PSS at start, about 57 MB after use, flat over repeated show
and hide. The daemon answers a key that shows the window or changes the query
in about 2 ms (median); files follow 50 ms after the last key plus the search.
RSS reads higher (about 90 MB), as it counts the shared GTK libraries and
fonts in full.

Planned: saved AI conversations and prompt templates.

## Installing

rn runs on Linux, on Wayland compositors with the layer-shell protocol
(sway, Hyprland, river, niri, labwc and the like; tested on sway). It does
not run on GNOME or KDE Plasma without layer-shell, nor on Windows or macOS:
its window is a layer-shell surface and its clipboard history needs
`wl-clipboard`.

On Arch Linux, install from the AUR:
[`rn-launcher`](https://aur.archlinux.org/packages/rn-launcher) builds the
release from source,
[`rn-launcher-bin`](https://aur.archlinux.org/packages/rn-launcher-bin) takes
its binaries. (The AUR's `rn` is an unrelated file renamer; as it has the same
command, the two cannot be installed together.)

```sh
yay -S rn-launcher-bin    # or rn-launcher
```

On other distributions, for x86_64 and aarch64:

```sh
curl -fsSL https://raw.githubusercontent.com/dborovcanin/rn/main/install.sh | sh
```

[`install.sh`](install.sh) takes the latest release, checks it against its
checksum and installs the `.deb` on Debian 13 or Ubuntu 25.10 and later, the
`.rpm` on Fedora, both with `sudo`, and the tarball into `~/.local` anywhere
else. Run it again to update. For the tarball it names the libraries still to
install. Options go after `| sh -s --`: `--tarball` installs without root,
`--prefix DIR` elsewhere than `~/.local`, and `--version X` another release. It
needs glibc 2.39 or later, so not Alpine; there, build from source.

Or do it by hand. Each [release](https://github.com/dborovcanin/rn/releases)
has, for both:

| File | For |
|---|---|
| `rn_<version>_<arch>.deb` | Debian 13, Ubuntu 25.10 and later: `sudo apt install ./rn_*.deb` |
| `rn-<version>-1.<arch>.rpm` | Fedora: `sudo dnf install ./rn-*.rpm` |
| `rn-<version>-linux-<arch>.tar.gz` | any other distribution: `tar -xzf rn-*.tar.gz -C ~/.local --strip-components=1` |

The packages pull in GTK, `gtk4-layer-shell` and `wl-clipboard`. With the
tarball, install them yourself (on Arch:
`pacman -S gtk4 gtk4-layer-shell wl-clipboard xdg-utils`). Each installs
`rn` and `rn-daemon`, the icon, a desktop entry and, under `share/doc/rn`,
this README and the example config. `SHA256SUMS` lists every file's checksum.

## Building

Needs Rust 1.88 or later, GTK 4.12 or later and `gtk4-layer-shell`, plus
`wl-clipboard` for the clipboard history and `xdg-open` to open files (on
Arch: `pacman -S gtk4 gtk4-layer-shell wl-clipboard xdg-utils`).

Used when present, each for one feature:

| Tool | For |
|---|---|
| `curl` | weather, translation |
| `bash`, `fish` or `zsh` | `!` commands, in the one you use |
| `notify-send` | reminders, a script's failure |
| `foot`, or `[files] terminal` | Open terminal on a file or folder |
| `codex`, `claude` | the AI chat, signed in with your own account |

```sh
make                  # release build: target/release/rn and rn-daemon
make install          # both to ~/.local/bin; PREFIX=/usr/local, DESTDIR as usual
make test lint        # tests, rustfmt and clippy
```

`make install` also installs the logo as the icon `rn` (16 to 512 px and
scalable, into `~/.local/share/icons/hicolor`) and a desktop entry that
toggles the window, and restarts a daemon already running, so the new build
takes over at once. `packaging/release.sh VERSION` builds the release
files into `dist/`; pushing a `v*` tag builds them for both architectures
and publishes the release, then updates the AUR packages (with the
`AUR_SSH_PRIVATE_KEY` secret set). `make aur-check` rewrites `packaging/aur`
for the current release without publishing; `make aur` also pushes it.

## Usage

```sh
rn                    # show or hide the window on root search
rn toggle clipboard   # show or hide it on a view: apps, files, clipboard, calc, scripts, weather, translate, calendar, reminders, emoji, ai
rn open files notes   # show a view with a query typed
rn run text           # open or run a script by name, with arguments after it
rn open --size 1200x800 calendar   # this time as large; also for toggle and run
rn quick power        # a menu of your own shortcuts, one key each (Quick actions below)
rn dmenu -p "Pick"    # a menu of stdin's lines; prints the one picked
rn clip pause         # stop recording the clipboard; resume, toggle, status
rn index              # rebuild the file index now
rn reload             # reread config.toml and theme.toml and rescan apps
rn check              # the views, prefixes and scripts, and any conflicts
rn query files report # search a view from the shell: title, subtitle, value
rn api                # the read-only API: JSON requests on stdin (below)
rn quit               # stop the daemon
rn version            # this version and the running daemon's
rn help               # the commands, views, prefixes and keys
```

Tab completes the commands, views, your scripts and your quick action menus
in fish, zsh and bash; the packages and `make install` set it up. After
`make install` into `~/.local`, zsh needs this in `~/.zshrc`, before
`compinit`: `fpath+=(~/.local/share/zsh/site-functions)`.

The daemon starts on the first `rn` command when it is not running.

Linux can swap out parts of the daemon while the window is hidden. When you
open it after a minute or more, rn has them read back in one go, so that a
long break does not make the window slow to appear.

### API

`rn api` lets other programs read what rn holds, without the daemon and
without changing anything: JSON request lines on stdin, a reply line each
on stdout, every request with `"version": 1`.

| Request | Reply |
|---|---|
| `{"version":1,"op":"hello"}` | `{"result":"hello","session":true}`: one process answers many requests |
| `{"version":1,"op":"list","query":"","before":null}` | a page of 50 clipboard entries, newest first, and `next_before` for the next page |
| `{"version":1,"op":"get","id":42}` | the entry's text, or `{"result":"png","bytes":N}` and the PNG |
| `{"version":1,"op":"thumbnail","id":42,"max_size":480}` | an image entry scaled to fit `max_size` |
| `{"version":1,"op":"search","view":"files","query":"report","limit":20}` | the view's best items, each with a `value` to act on: a path, a desktop-entry id, an emoji, a URL, a result |
| `{"version":1,"op":"views"}` | the views and web search engines a search can name |

The clipboard operations follow the clipboard-history protocol of the
Slate notes app, so its clipboard panel reads rn's history with
`argv = ["rn", "api"]`. `rn api DIR` reads a data
directory other than `$XDG_DATA_HOME/rn`. `rn query [--json] [--limit N]
<view> [text]` prints a search as tab-separated rows or JSON lines.

- **Clipboard pages:** pinned entries first, then by when last copied.
  Each entry has `id`, `captured_at` (Unix seconds), `kind` (`text`,
  `link`, `file`, `image`), `preview`, `pinned` and `mime`, and images
  `width` and `height`. Pass `next_before` back as `before`, unread; it is
  `null` on the last page. `get` gives a file copy as paths, one a line.
- **Search items:** `view`, `provider`, `title`, `subtitle`, `icon`,
  `kind` (`app`, `file`, `calc`, `weather`, `calendar`, `reminder`, `note`,
  `emoji`, `web`, `clipboard`) and
  `value`, best first; `limit` is at most 50. A prefix in `query` (`f:`,
  `gh:`) switches views as in the window. Weather comes from the cache
  only; nothing is ever fetched. Calendar returns the selected ISO date or the copyable values for a
  conversion or day count. An empty query returns today's date. Reminders
  come by time, overdue ones first, with the local day and time as `value`.
  `root` gives calculations, apps and files only: the window's rows for quick
  action menus, scripts, Weather, Calendar, Reminders and Emoji are not in it.
  Weather, Calendar, Reminders and Emoji are views to search by name; menus,
  scripts and Translate are not.
- **Errors:** `{"result":"error","message":"…"}`, so a client always gets
  a line to show.

### Sway

Start the daemon with the session, so the first key press is instant and
the clipboard history is recorded from login (only a running daemon records
it):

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
| | root | calculations and time conversions; apps, quick action menus, scripts, Weather, Calendar, Reminders, Emoji and Translate whose name matches, in one ranking, a name with a word that starts with the query first; the same matched by a word of their description or keywords; files (from 2 characters) |
| `a:` | Applications | apps; all of them, most used first, before you type |
| `f:` | Files | files and directories, with a preview and details of the selected one |
| `c:` | Clipboard | the history, newest first, with a preview |
| `=` | Calculator | calculations and conversions alone |
| `!` | your shell, in root | run a command on activation |
| `s:` | Scripts | the scripts in `~/.config/rn/scripts` |
| `w:` | Weather | now, the next 12 hours and 3 days at home, the first of `[weather] places`; with more places, each one's reading first; `w: Paris` for another place |
| `l:` | Translate | the text typed in each of `[translate] languages`; `l: thanks to French` for another |
| `e:` | Emoji | every emoji, by name, shortcode or group; the ones you pick first |
| `cal:` | Calendar | a month grid with each day's reminders and notes, date arithmetic, timezones and Unix timestamps |
| `rem:` | Reminders | reminders and notes overdue and to come |
| `ai:` | Quick AI | a chat with what follows as the question (Tab in root does the same) |
| `web:` | Web search | opens the default engine's search page (DuckDuckGo); `gh:`, `aw:`, `rs:` for GitHub, Arch Wiki, docs.rs |
| `:` | | the views, web search engines and scripts with a prefix |

Type a view prefix in root to switch. Backspace on an empty field goes back.
The `!` command stays in the root field until you run it.

These are the defaults. Set your own in the config, `""` for none:

```toml
[views.clipboard]
prefix = "v"
```

A prefix you set wins over another view's default, and one you free can go
to a script (`@prefix`) or a web engine (`[web]`). `=` works without a colon,
and `!` is reserved for commands. `rn check` lists every prefix and any
conflicts.

### Keys

| Key | Does |
|---|---|
| Up, Down, Ctrl+J, Ctrl+K | move |
| Return | activate the selected result or run a `!` command and show its output |
| Alt+Return | open [actions for the selected result](#actions-on-a-result) |
| Ctrl+Return | run a `!` command silently, search text in a folder, open a file's folder, or copy a calculation with its expression (just the number for temperatures) |
| Shift+Return | run a `!` command in the configured terminal, run a selected program directly, or open a terminal for other files and folders |
| Ctrl+C | copy selected text, a file or folder path, or finished command output |
| Ctrl+R | after `!`: search your shell's history |
| Right, End | after `!`: take the suggested command |
| Ctrl+W | delete the word before the cursor, in any field |
| Ctrl+P | pin or unpin a clipboard entry (pinned ones are never evicted) |
| Delete | remove a clipboard entry (with the cursor at the end of the field) |
| Tab | ask AI about the root query, except for `!` commands |
| Ctrl+N, Ctrl+M | in the chat: a new chat; the model list |
| Return | in the chat: send; with the input empty, stop the reply |
| Return, Backspace | in the calendar: open the selected day's list, or the item selected there; go back to the month |
| Tab | in the calendar: from the field to the list of notes and reminders, and back |
| / | in the calendar, with nothing typed: search all notes and reminders; Escape goes back |
| Alt+N | in the calendar: write a new note on the selected day |
| Left, Right | in the calendar: the previous or next day, also in a day's list |
| Space, Delete | on an item of the planner: tick it off or not; delete it, of a repeat only that day (Ctrl+Delete: every one) |
| Tab | on an item in `rem:` or found by a search: edit it |
| Ctrl+D | in an open item: go to its day and time, and back to the text |
| Ctrl+F | in an open item: find in its text; Return and Shift+Return go to the next and the previous place |
| Ctrl+B, Ctrl+I, Ctrl+Shift+X, Ctrl+E | in an item's text: bold, italic, strikethrough, code, on and off |
| Ctrl+T | in an item's text: make the line a task, then tick it off and not again |
| Escape, Ctrl+Return | in an open item: save it and go back; hiding rn saves it too |
| Escape | close the action menu first, otherwise hide rn and stop any command streaming output |

### Shell commands

Type `! printf 'hello' | tr a-z A-Z` in root. Nothing runs while you type
or through the read-only API. Return or a click on the row runs the command
in your home directory, with your login shell. The output view streams
stdout and shows the end of stderr on failure. Escape closes the view and
stops a running command. Return copies output. Ctrl+C also copies finished
output when no text is selected. Output past 2000 lines or 1 MB is not
shown, but the command goes on.

Ctrl+Return hides rn and runs silently, reporting failures by notification.
Both modes use the normal script timeout of 30 seconds. For interactive or
long-running commands, Shift+Return passes `-e`, the shell and the command to
the terminal configured under `[files]`.

`[shell] program` picks another shell: `bash`, `fish` or `zsh`. Commands run
with that shell's own config, so aliases and functions work. If yours is slow
to load, `config = false` leaves out what only an interactive shell reads.

While you type, the newest matching command of your shell's history appears
in grey after the cursor; Right or End takes it. Ctrl+R searches the history
for the words typed, in any order, newest first, and pressed again goes to
the next result. Return puts the selected command in the field without
running it, and Escape goes back. The commands you run in rn are not added to
the history, and `rn query` and `rn api` do not list it. Of a long history,
the newest 20,000 commands in its last 4 MB are used. `[shell] history =
false` turns both off.

### Actions on a result

The footer shows what Return does and, for results with more to do,
**Actions**. Press Alt+Return for a panel of them, each with its keys. Use Up
and Down to choose an action, then Return to run it, or press its keys, which
also work without the panel. Escape closes it.

| Selected result | Available actions |
|---|---|
| File | Open, run (programs only), open containing folder, open terminal, copy path, copy filename, run a file action script |
| Folder | Open, search text, open terminal, copy path, copy folder name, run a file action script |
| Application | Open, copy application name, copy desktop ID |
| Web search | Open in browser, copy URL |
| Calculation with an alternate copy format | Copy result, copy with expression |
| Clipboard entry | Copy, pin or unpin, delete, pause or resume recording |
| `!` command | Run, run silently, run in a terminal |
| Reminder or note | Edit, open its day (in `rem:`), tick off, snooze a reminder that is due, delete |

**Search text** requires the [live script named `text`](#scripts) with a
directory argument. For temperatures, **Copy with expression** copies the
bare number. Colors and calendar conversions have no alternate copy format.
Select the format you want and press Return.

A script with `@action file` appears only in the actions for files and
directories. It receives the selected path as both `$1` and `$RN_PATH`.
Use `silent` or `output` mode without `@arg`, `@prefix` or `@every`.
See [Open in editor](examples/scripts/open-editor).

### Scripts

[Optional scripts](examples/README.md) add projects, Sway windows, SSH
hosts, Git branches and worktrees, and timers. Install only those you use.

Any executable in `~/.config/rn/scripts/` is a script; the folder is
watched, so a new one shows up at once. Comment lines starting with `@`
among its first 30 lines describe it (any of `#`, `//`, `--`).
Save this example as an executable named `text` to use Ctrl+Return on a
folder result. The selected folder appears as a path pill and scopes the search
for that view.

```bash
#!/usr/bin/env bash
# @title    Search text
# @subtitle rg in a directory
# @icon     text-x-generic
# @mode     live
# @prefix   t
# @arg      dir "Directory" ~
if [ "$RN_PHASE" = select ]; then exec xdg-open "$2"; fi
[ -n "$1" ] && rg --no-heading -n -m 50 -- "$1" "$RN_ARG_dir" |
    awk -F: '{f = $1; n = $2; sub(/^[^:]*:[^:]*:/, ""); print $0 "\t" f ":" n "\t\t" f}'
```

| Key | What it does |
|---|---|
| `@title`, `@subtitle`, `@icon` | the row; the title defaults to the file name, the icon is a name or a path |
| `@mode` | `silent` (the default): run and hide, a notification only on failure; `output`: show stdout as text; `list`: run once, each line a row, filtered by typing; `live`: run again on every key with the query as `$1` |
| `@prefix` | opens the script as a view on `<prefix>:` |
| `@arg name "Placeholder" default` | an extra field beside the search field, kept between runs; repeatable |
| `@keywords` | more words to find it by in root |
| `@root no` | only in `s:`, not in root |
| `@timeout 10` | seconds before a `silent` or `output` run is stopped (default 30) |
| `@countdown yes` | For list scripts, prepend a Unix deadline in seconds and a tab to each row. rn highlights the row, counts down once a second and removes it at expiry. Ctrl+C runs the selection handler and removes the row on success while keeping the view open. Return does nothing. |
| `@every 6h` | also run in the background this often and when the daemon starts (`s`, `m`, `h`, `d`; at least 1 minute) |

- **Directory fields:** An argument named `dir` or `directory` has a folder
  picker. Click the folder icon, or press Ctrl+O while the field has focus.
  In Search text, use the picker to change the folder. Hover over the path
  in either Search text view to see the full path. Other scripts also accept
  paths typed directly.
- **Rows** (`list` and `live`) are `label<TAB>subtitle<TAB>icon<TAB>value`;
  only the label is needed, so plain `ls` output works. Picking a row runs
  the script again as `script select <value>`. On selection, `RN_SECONDARY`
  is `1` for Ctrl+Return and `0` for Return or a click. `RN_TERMINAL` holds
  the configured `[files] terminal` command. The [Projects script](examples/scripts/projects)
  uses Return for a terminal in the repository and Ctrl+Return for the editor.
- **Environment:** `RN_QUERY` (what was typed), `RN_PHASE` (`run` or
  `select`), `RN_CLIPBOARD` (the clipboard's text) and `RN_ARG_<name>` for
  each field, `~` expanded.
- **Processes:** every run is its own process group, stopped when a newer
  key, a hide or the timeout comes. To open an app that outlives the script,
  start it with `setsid -f`, after `unset "${!RN_@}"` in Bash so it does not
  inherit the clipboard's text.

A currency rates script, for example, is `@every 6h` and writes
`~/.cache/rn/rates`, one `CODE<TAB>units per base currency` a line, which
the calculator converts with. `rn check` lists every script and prefix, and
warns about a prefix taken twice.

`rn dmenu` is a `list` script fed from stdin: it prints the picked row's
value and exits 0, or exits 1 on Escape. With nothing matching, Return
prints what was typed. `-p` sets the field's placeholder, `-n` the label
beside it, as in `vicinae dmenu`. `--preview` shows the selected row's file
beside the list, as the files view does: a picture, the start of a text, or an
icon, above its details. The file is the row's value, a path that is absolute,
from `~` or relative to where `rn dmenu` runs: `fd -t f | rn dmenu --preview`.
A menu accepts up to 100,000 rows within the daemon's 16 MiB limit on the
encoded request.

### Quick actions

A quick action is a key for an app, a script or a command. They are grouped
in menus, under `[quick]` in the config, and `rn quick <menu>` shows one:

```toml
[quick.power]
icon = "system-shutdown"

[[quick.power.actions]]
key = "s"
title = "Suspend"
icon = "system-suspend"
command = "systemctl suspend"

[[quick.power.actions]]
key = "Shift+s"
title = "Shutdown"
icon = "system-shutdown"
command = "systemctl poweroff"
warning = true

# Without settings of its own, a menu is only its actions:
[[quick.main]]
key = "f"
app = "firefox"

[[quick.main]]
key = "t"
script = "text"            # ~/.config/rn/scripts/text, see Scripts
```

| Key | What it does |
|---|---|
| `app`, `script`, `command` | what to run, one of them: a desktop entry's id (`firefox`; `vendor-demo` for `vendor/demo.desktop`), a script's name, or a shell command line |
| `key` | a character or `F1` to `F12`, after any of `Ctrl+`, `Alt+` and `Shift+`: `s`, `Shift+s`, `Alt+s`, `F5`; optional |
| `title`, `icon` | the row; an app's or a script's own by default, and a command needs a title. The icon is a name in the icon theme or the path of an image, from `/` |
| `warning` | `true` asks "Are you sure?" in a pop-up first |

A menu has any name you give it: `[quick.web]` makes `rn quick web`, titled
Web. A name with other characters than letters, digits, `-` and `_` needs
quotes: `[quick."my menu"]`. Its own settings, all optional:

| Key | What it does |
|---|---|
| `icon` | the menu's icon in root search, a name or a path as above |
| `list` | Name of a list script without arguments. Opening the menu loads its rows below the shortcuts. Return runs the script’s selection handler. |
| `enabled` | `false` keeps it out of root search; `rn quick` still opens it |

Root search lists the menus among the apps, found by name or by an action's
title (`reboot` finds Power) and ranked with them. Only opening one from
there counts as use, so its key binding does not lift it over the apps.

An action's key runs it at once. A key that types something does so only
with the field empty, as any other text filters the menu; one with Ctrl or
Alt, or a function key, always does. Arrows and Return work as everywhere.

- A key is used once in a menu; another menu can use it again.
- With Shift, only letters and function keys: for `!` write `!`.
- Ctrl with A, C, J, K, N, P, U, V, W, X or Z stays rn's and the field's.
  Super is not available, and what the compositor binds never reaches rn.
- `command = "rn quick power"` opens one menu from another.
- For rows that change, such as networks or windows, write a `list` script
  (see Scripts) and give it a key here.

The pop-up of a `warning` action opens on Cancel. Left, Right and Tab move
between its buttons and Return takes one; Escape, or a click beside it, goes
back to the menu.

Missing apps and scripts appear dimmed with their shortcuts disabled. Menus
with no valid actions are omitted and reported by `rn check`.

A command that fails shows a notification. `rn check` lists the menus and
what is wrong in them.

Only the compositor can take a key while another window has the focus, so
bind one to each menu; pressed again, it closes the menu:

```
bindsym $mod+Escape exec rn quick power
```

### Config

`~/.config/rn/config.toml`, every key optional.
[`config.example.toml`](config.example.toml) lists every setting at its
default, with what each does; copy it and change what you need:

```sh
cp config.example.toml ~/.config/rn/config.toml
```

| Section | Holds |
|---|---|
| `[files]` | the directories indexed (`dirs`), what to skip in them (`exclude`), how often, how many folder sizes are remembered (`folder_sizes`, 1000), the terminal |
| `[clipboard]` | recording, retention, and link favicons |
| `[footer]` | `time_format` for the footer and calendar clocks and `date_format` for the footer's date and the calendar's selected date, in strftime-style codes. An empty `time_format` hides both clocks. An empty `date_format` uses the ISO date. `show_date = false` leaves the date out of the footer. |
| `[window]` | width, full height, compact mode, animations |
| `[views.<name>]` | `width`, `height`, `compact` and `prefix` for a single view |
| `[weather]` | on or off, the places (the first is home), units |
| `[translate]` | the languages a text is translated into |
| `[web]` | the default engine and each engine's URL and prefix |
| `[quick]` | the quick action menus |
| `[shell]` | the shell `!` commands run in, and whether with its config and history |
| `[ai]` | the default AI tool, and each one's model and effort |

Set `[window]` `width` and `height` in logical pixels. The defaults are
960 × 620. Compact search uses the configured width and shows only the
search field until results appear. GTK may grow the window to fit its
contents if a dimension is too small.

A view can have a size of its own. A dimension left out is the one in
`[window]`:

```toml
[views.calendar]
width = 1200
height = 800
```

The window is centred for the size of each view, so the search field moves
when you go to a view of another height. Scripts, web engines, quick action
menus and `rn dmenu` have the size in `[window]`.

`--size` sets it for one call of `rn toggle`, `rn open` or `rn run`, before
the name of the view or script, and goes before `[views]`. It lasts until you
go to another view or open this one again without it:

```
bindsym $mod+Shift+c exec rn toggle --size 1400x900 calendar
bindsym $mod+n exec rn run --size 1000x700 notes
```

With `[window] compact = false`, root opens full with Suggestions: what you
use most, then your other apps. Typing replaces them in place with Results and
Files, each with its number, so the window and the first row do not move.

`[window] compact` is for the root search. Other views open full, except
`calc` and `translate`, which list nothing until you type. Set any of them
by name:

```toml
[views.apps]
compact = true
```

`calendar` and `ai` always open full.

`rn reload` applies every setting but these, which are read when the
daemon starts (`rn quit`, then any `rn` command): `[clipboard]`, and
`[files]` `dirs`, `exclude`, `rescan_minutes` and `folder_sizes`.

Set `favicons = true` under `[clipboard]` to show site icons beside visible
web links. On a cache miss, rn sends the hostname to Google's favicon
service and keeps the icon in `~/.cache/rn/favicons`. Restart the daemon
to apply this setting.

### Theme

`~/.config/rn/theme.toml` sets the window's look; every key is optional,
and `rn reload` applies it. The defaults:

```toml
[colors]
background = "#1e1e2e"
foreground = "#cdd6f4"
border = "#89b4fa"         # the frame
accent = "#89b4fa"         # the view's chip and the selected row
accent_foreground = "#1e1e2e"
clipboard_match = "#ff6b6b" # matching text in the clipboard list and preview
danger = "#f38ba8"         # errors, and the button that goes ahead in a warning

[font]
family = "JetBrainsMonoNL NF"
size = 12.0                # points, a row's title; the rest is sized from it

[window]
opacity = 1.0              # the background's; text stays opaque
border_width = 3           # the frame, pixels
radius = 16                # the window's corners, pixels
radius_item = 10           # a row's corners
icon_theme = "Papirus-Dark"
```

### Files rn keeps

| Path | Holds |
|---|---|
| `~/.cache/rn/files.idx` | the file index |
| `~/.cache/rn/weather*.json`, `rates` | the forecasts, the currency rates |
| `~/.local/share/rn/` | the clipboard history, the planner (`planner.db`) and the use counts behind the ranking |
| `~/.local/state/rn/` | the values last typed into script fields |

Each follows its XDG variable when set.

## Testing

```sh
make test             # unit tests and end-to-end tests in a headless sway
python3 scripts/demo.py # regenerate assets/demo.gif with stock Sway, swaybg, grim and ImageMagick 7
make perf             # speed and memory against their budgets (release build)
make fuzz             # every fuzz target for FUZZ_TIME seconds (nightly, cargo-fuzz)
```

The end-to-end tests run the real daemon in a private headless sway, with
its own home, clipboard and data directories: they never show a window on
your screen or touch your clipboard. They are skipped when sway is not
installed, and those of the shell history when fish is not. CI runs rustfmt, clippy and every test on Debian trixie for each
push and pull request.

`rn rows`, `rn footer`, and `rn mem` are available in debug builds.
`make perf` enables them in its optimized build with the `diagnostics`
feature. Use `cargo test --release --features diagnostics --test e2e` to
run the end-to-end suite in an optimized build.

Each performance budget is about three times what was measured when it was
set:

| Check | Measured | Budget |
|---|---|---|
| Show or hide, client included | 1.1 ms | 10 ms |
| A key typed in root or apps | 1.2 ms | 10 ms |
| A key typed in a 2000-entry clipboard history | 1.3 ms | 10 ms |
| A key searching a 20,000-command shell history, worst | 0.4 ms | 3 ms |
| File search, 1M paths | 10 ms | 30 ms |
| A key typed into a calculation, worst | 0.3 ms | 1 ms |
| A runaway calculation (`2^100000000`) given up | 100 ms | 150 ms |
| Recording a copy | 0.6 ms | 2 ms |
| A key typed for the planner, worst | 3.5 µs | 20 µs |
| A key searching 1,000 planner items | 0.3 ms | 1 ms |
| Cold start to shown | 70 ms | 300 ms |
| Memory with apps shown | 58 MB | 120 MB |
| Memory growth over 40 show and hide cycles | 0 MB | 4 MB |

### Release benchmark results

The table above records the original measurements used to set the budgets.
At `84a5010`, the release tests under headless Sway measured a 96 ms cold
start, 2.3 ms median toggle, 5.1 ms median search and 4.9 ms median live
script input. Memory rose from 48.7 to 48.8 MB PSS over 40 more show/hide cycles
and reached 49.8 MB with apps shown. The calculator test measured 4.5 µs
median and 0.44 ms worst per key. A runaway query stopped after 101 ms.

**Clipboard search exceeded the 10 ms budget** with 2,000 entries.
The first two runs measured 20.1 and 24.3 ms median. Three alternating
runs gave medians of 19.7, 23.2 and 4.6 ms at `84a5010`, and 21.6, 21.5
and 22.6 ms at its parent `0f38739`. Both revisions missed the target.
These runs leave the cause unresolved.

To repeat the clipboard check on a system with Sway installed, run

```sh
cargo test --release --features diagnostics --test perf_e2e searching_a_full_clipboard_history_is_fast -- --nocapture
```

## License

Apache License 2.0, see [LICENSE](LICENSE).

The city names in `src/calendar/cities.txt` are from
[GeoNames](https://www.geonames.org), under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
