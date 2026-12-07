# muster

A terminal multiplexer for running Claude Code, for Linux. See
`docs/REQUIREMENTS.md` for what it promises and what it does not.

State: milestone M2. Tabs, workspaces, sidebar, config, scrollback and copy
mode. No split panes, agent status or SSH host picker yet.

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

`ctrl+b ctrl+b` sends a real `ctrl+b` to the program.

Copy mode: move with `h j k l`, arrows or page keys; `g` and `G` jump to the
ends; `/` searches, `n` and `N` step through matches; `v` starts a selection,
`y` copies it; `q` leaves.

The mouse wheel scrolls back. A click in the sidebar selects a tab. To select
text with the mouse as before, hold Shift, or set `mouse = false`.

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
```

Action names for `[keys]`: `help`, `detach`, `new_tab`, `close_tab`,
`next_tab`, `prev_tab`, `rename_tab`, `move_tab_left`, `move_tab_right`,
`toggle_sidebar`, `copy_mode`, `workspace_picker`, `new_workspace`,
`rename_workspace`, `close_workspace`, `reload_config`.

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
