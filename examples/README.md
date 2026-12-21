# Optional rn scripts

Copy individual executables into your scripts directory. For example, from
the repository root, install the project switcher and validate the config
with these commands.

```sh
install -Dm755 examples/scripts/projects "${XDG_CONFIG_HOME:-$HOME/.config}/rn/scripts/projects"
rn check
```

| Script | Open with | What happens on Return |
|---|---|---|
| [projects](scripts/projects) | `p:` | Open the configured `[files] terminal` in the selected repository. Ctrl+Return opens it in your editor. Projects lists Git repositories directly under one folder, initially `~/Projects`. |
| [windows](scripts/windows) | `win:` | Focus the selected Sway window. Requires `swaymsg` and `jq`. |
| [ssh-hosts](scripts/ssh-hosts) | `ssh:` | Open a terminal and connect to a literal Host alias from `~/.ssh/config`. Includes and patterns are skipped. |
| [branches](scripts/branches) | `git:` | Switch the chosen repository to the selected local branch with `git switch`. |
| [worktrees](scripts/worktrees) | `wt:` | Open a worktree of the chosen repository in your editor. |
| [timer](scripts/timer) | `timer: 5m` | Schedule a desktop notification using the systemd user manager and `notify-send`. Accepts seconds, minutes or hours, such as `30s` or `1h`. |
| [timers](scripts/timers) | `timers:` | Press Ctrl+C to cancel a listed rn timer. Requires `systemctl` and `jq`. |
| [open-editor](scripts/open-editor) | Alt+Return on a file or folder | Choose **Open in editor** to open that path. |

For directory fields, Ctrl+O opens the folder picker. The editor defaults
to `code` and the SSH terminal to `foot`. Set `RN_EDITOR` and `TERMINAL`
in the daemon environment to change them. Each variable names a single
executable. The terminal must accept `-e`.

For one-key timers, install both timer scripts and append [timers.toml](timers.toml)
to your rn config. Run `rn reload`, then `rn quick timer`. Each time the menu opens,
it shows active timers with live countdowns and end times below the presets. Select a timer
and press Ctrl+C to cancel it while keeping the menu open. The presets need
`rn` on the daemon's PATH.
