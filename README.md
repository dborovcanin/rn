# rn

A small launcher for sway: one window, one search field, one list. Written in
Rust on GTK4 and `gtk4-layer-shell`, with no extension runtime.

The goal is to cover what a launcher like vicinae is used for day to day
(applications, files, live text search, clipboard history, calculator and
conversions, weather, web search, AI chat and custom scripts) in about
100 MB of memory, with view prefixes typed straight into the field (`f:`,
`c:`, `=`) and a read-only API for other programs.

## Status

Early prototype, built to measure memory before the real build order. It
has:

- a daemon that keeps the window between uses, and a client that starts it
  when needed and talks to it over `$XDG_RUNTIME_DIR/rn.sock`
- a layer-shell window with compact mode: the field alone until you type
- applications from desktop entries, ranked by fuzzy score, with their
  actions, launched detached
- views and prefixes: root search and `a:` for applications; `:` lists them
- `rn mem`, the daemon's memory split into anonymous and file-backed

Measured on cairo: about 40 MB PSS at start, 60-70 MB after use, flat over
repeated show and hide.

Everything else is planned in [DESIGN.md](DESIGN.md), with the build order
at its end.

## Building

Needs Rust 1.88 or later, GTK 4.12 or later and `gtk4-layer-shell` (on Arch:
`pacman -S gtk4 gtk4-layer-shell`).

```sh
make                  # release build: target/release/rn
make install          # to ~/.local/bin; PREFIX=/usr/local, DESTDIR as usual
make test lint        # tests, rustfmt and clippy
```

After installing over a running daemon, `rn quit` so the next key starts
the new one.

## Usage

```sh
rn                    # show or hide the window on root search
rn toggle apps        # show or hide it on a view
rn open apps fire     # show a view with a query typed
rn mem                # the daemon's memory
rn quit               # stop the daemon
```

In sway:

```
bindsym $mod+d exec rn toggle
bindsym $mod+Shift+d exec rn toggle apps
```

Keys in the window: type to filter, Up and Down (or Ctrl+J and Ctrl+K) to
move, Return to launch, Backspace on an empty field to leave a view, Escape
to hide.

## License

Apache License 2.0, see [LICENSE](LICENSE).
