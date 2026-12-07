# muster

A terminal multiplexer for running Claude Code, for Linux. See
`docs/REQUIREMENTS.md` for what it promises and what it does not.

State: milestone M4. Tabs, workspaces, split panes, sidebar, Claude Code status
marks, SSH host picker with reconnect, config, scrollback and copy mode.

## Build and run

```
cargo build --release
./target/release/muster
```

`muster ls` lists workspaces and tabs. `muster kill-server` stops everything.
`exit` in the last shell also stops the server.

## Keys

The prefix is `ctrl+b`. `ctrl+b ?` shows this list with your own bindings.

| Key | Does | Key | Does |
| --- | --- | --- | --- |
| `q` | detach | `c` | new tab |
| `X` | close tab | `n` / `p` | next / previous tab |
| `1`..`9` | go to tab | `T` | rename tab |
| `<` / `>` | move tab left / right | `b` | show or hide the sidebar |
| `w` | choose a workspace | `N` | new workspace |
| `W` | rename workspace | `D` | close workspace |
| `[` | copy mode | `R` | reload the config |
| `v` / `-` | split right / below | `x` | close pane |
| `h j k l` | focus pane left, down, up, right | `tab` | next pane |
| `z` | zoom pane, and back | `r` | resize: `h j k l` move the border |
| `o` | go to the next session waiting for you | `s` | open an SSH host in a new tab |

`ctrl+b ctrl+b` sends a real `ctrl+b` to the program.

Copy mode: move with `h j k l`, arrows or page keys; `g` and `G` jump to the
ends; `/` searches, `n` and `N` step through matches; `v` starts a selection,
`y` copies it; `q` leaves.

The mouse wheel scrolls back. A click in the sidebar selects a tab. To select
text with the mouse as before, hold Shift, or set `mouse = false`.

## Claude Code status

```
muster setup claude
```

shows the hooks it would add to `~/.claude/settings.json` and a small script
under `~/.config/muster/`, and writes them only if you answer `y`. The old
settings are kept as `settings.json.before-muster`. Restart Claude Code after.

Each tab then shows a mark in the sidebar and status bar: `●` working, `!`
waiting for you, `✓` done. When a session in a tab you are not looking at
starts waiting, the terminal bell rings and the status bar names the tab.
`ctrl+b o` takes you there. `muster ls` shows the same states.

The marks are advice, not proof: any program can print the sequence that sets
the mark of its own pane.

## SSH

`ctrl+b s` lists the `Host` names from `~/.ssh/config` (names with wildcards
are left out). Type to filter, Enter opens a tab that runs the system `ssh`
as `ssh -- <host>`. muster adds no options and never sees your keys or
passwords; they go straight to `ssh`.

When `ssh` ends, the pane stays and says so. `r` or Enter reconnects, `x`
closes it. A new tab or split made from an SSH pane is a local shell.

Hosts can be coloured or marked as production in the config. A production
host is shown in red with `PROD` in the sidebar, the status bar and on the
pane itself. Programs on a remote host cannot set your clipboard unless you
allow it for that host.

## Config

`~/.config/muster/config.toml`. It must be your own file and not writable by
group or others, or muster ignores it. Everything is optional:

```toml
prefix = "ctrl+b"
mouse = true
scrollback = 10000
osc52_write = true                      # may programs set the clipboard
clipboard = ["/usr/bin/wl-copy"]        # default: wl-copy, xclip or xsel

[sidebar]
visible = true
width = 24

[theme]                                 # "#rrggbb", "default" or 0 to 255
accent = 4
bar_fg = 15
bar_bg = 236
dim = 244

[keys]
new_tab = "c"

[hosts.web1]
color = 11

[hosts.db-prod]
production = true
clipboard = false                       # default; true lets it set the clipboard
```

Other top-level keys: `bell = false` silences the waiting bell, and
`ssh = "/path/to/ssh"` picks the SSH program.

Action names for `[keys]`: `help`, `detach`, `new_tab`, `close_tab`,
`next_tab`, `prev_tab`, `rename_tab`, `move_tab_left`, `move_tab_right`,
`toggle_sidebar`, `copy_mode`, `workspace_picker`, `new_workspace`,
`rename_workspace`, `close_workspace`, `reload_config`, `split_right`,
`split_down`, `focus_left`, `focus_down`, `focus_up`, `focus_right`,
`next_pane`, `prev_pane`, `close_pane`, `zoom`, `resize_mode`, `jump_blocked`,
`host_picker`.

The server log is `$XDG_RUNTIME_DIR/muster/server.log`. It never contains pane
content or keystrokes.

## Checks

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
cargo audit
```
