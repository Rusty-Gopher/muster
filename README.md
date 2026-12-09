# muster

A terminal multiplexer for running Claude Code, for Linux. See
`docs/REQUIREMENTS.md` for what it promises and what it does not.

State: built and tested by machine, not yet used for real. It is ready when
the run in `docs/ACCEPTANCE.md` passes on the owner's desk. `docs/STATUS.md`
has the state of every requirement.

## Install

Needs Linux, `rustup` and a C linker (`gcc`). The Rust version is pinned in
`rust-toolchain.toml` and fetched by `rustup` on the first build.

```
make install
```

builds the release binary and copies three files under `~/.local`: the
binary to `bin/muster`, a manual page (`man muster`) and bash completion.
`make install PREFIX=/usr/local` installs elsewhere. Nothing else is written,
and nothing runs as root.

Then:

```
muster doctor         # what protects this install, and what does not
muster                # start; ctrl+b ? lists the keys, ctrl+b q detaches
muster setup claude   # optional: status marks for Claude Code
```

Optional programs muster uses if present: `wl-copy`, `xclip` or `xsel` for
the clipboard, `xdg-open` for links, `ssh`.

To start muster with every terminal window, set the terminal's command to
`muster`. If muster cannot start, it runs your shell instead, so the window
is never dead.

### Upgrade

Run `make install` again. A session that is already running stays on the old
build. The next `muster` says so and asks: Enter attaches to it as it is, `r`
restarts it with the new build and closes everything running in it.
`muster doctor` shows the same state. If the new build speaks another
protocol, `muster` says so and leaves the panes alone.

### Remove

```
muster kill-server
make uninstall
```

This leaves your own files: `~/.config/muster`, `~/.local/state/muster`, and
the Claude Code hooks. To drop the hooks, copy
`~/.claude/settings.json.before-muster` back over `settings.json`, or delete
the entries that mention `claude-status.sh`.

## Use

`muster ls` lists workspaces and tabs. `muster kill-server` stops everything.
`muster doctor` checks the socket and file modes, your config, the clipboard
and link helpers, SSH forwarding in `~/.ssh/config`, and two kernel settings.
`exit` in the last shell also stops the server.

`muster -s work` uses a separate session named `work`, with its own tabs.

If the server is killed or the machine restarts, the next `muster` opens the
same workspaces and tabs in the same directories. SSH tabs come back
disconnected and wait for `r`. Programs are not restored. Stopping muster on
purpose forgets the layout.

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
| `H J K L` | swap with the pane in that direction | `P` | rename pane |
| `g` | go to any workspace, tab or pane | `e` | open the scrollback in `$EDITOR` |

`ctrl+b ctrl+b` sends a real `ctrl+b` to the program.

Copy mode: move with `h j k l`, arrows or page keys; `g` and `G` jump to the
ends; `/` searches, `n` and `N` step through matches; `v` starts a selection,
`y` copies it; `q` leaves.

`ctrl+b e` opens the scrollback in `$EDITOR`. That text came from the
programs in the pane, so treat the file as untrusted. vi, vim and nvim are
started with modelines off; in another editor, make sure it does not act on
settings written inside a file.

The row above the panes lists the tabs of the current workspace. Click one to
go to it, click it twice to rename it (or `ctrl+b T`), click `+` to open a
new tab. When the tabs do not fit, `‹` and `›` mark the hidden ones and a click
on either goes to the nearest hidden tab. A right click on a tab or a workspace opens a short menu: rename,
move, new, close. Esc or a click elsewhere leaves a menu or a question
without changing anything. The sidebar lists the workspaces under a heading, each with its
number of tabs and the most urgent mark among them. Click one to go to it,
click it twice to rename it, click `+ workspace` to make a new one. There is no status bar:
the last row belongs to the panes, and a question or a message is drawn over
it only while it is needed. Drag the sidebar's edge to
make it wider or narrower; `width` under `[sidebar]` sets the size it starts
with.

Mouse: the wheel scrolls back; a click selects a tab in the tab row, a workspace in the
sidebar, or focuses a pane; dragging a border resizes; dragging inside a pane selects text and
copies it when you let go. Ctrl+click on a web link shows the whole address
and the site it really goes to, and opens it only if you press `y`. Hold Shift to use the terminal's own
selection instead, or set `mouse = false`.

## Claude Code status

```
muster setup claude
```

shows the hooks it would add to `~/.claude/settings.json` and a small script
under `~/.config/muster/`, and writes them only if you answer `y`. The old
settings are kept as `settings.json.before-muster`. Restart Claude Code after.

Each tab then shows a mark in the tab row, and its workspace in the sidebar: `●` working, `!`
waiting for you, `✓` done. When a session in a tab you are not looking at
starts waiting, the terminal bell rings and a message names the tab.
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
host is shown in red with `PROD` in the tab row and on the
pane itself. Programs on a remote host cannot set your clipboard unless you
allow it for that host. That rule covers hosts opened through the host
picker. An `ssh` you type yourself in a local shell counts as a local
program, which may set the clipboard unless `osc52_write = false`. Every time
a program sets the clipboard, a message on the last row says so.

## From another device

muster has no network listener and no app. To reach your sessions from a
phone or another computer, log in to the workstation with SSH and run
`muster` there:

```
ssh you@workstation
muster
```

Everything is as you left it: workspaces, tabs and running programs. Only one
client is attached at a time. Attaching from the phone detaches the desktop,
which shows "another client attached"; run `muster` at the desk to take it
back. `ctrl+b q` detaches and leaves everything running. If the connection
drops, log in again and run `muster`; nothing is lost.

The sidebar hides itself when it would leave the panes fewer than 60 columns,
so a phone in portrait gets the whole width. Below 80 columns the tabs are
packed tighter. When not all tabs fit, `‹` and `›` at the ends of the tab row
show there are more; tap one to go to the next hidden tab. Panes take the size
of the attached screen and get the old size back when you reattach.

Copying text in muster puts it on the workstation's clipboard, not the
phone's.

Keep the access tight: log in with a key that has a passphrase, turn off
password login, and reach the workstation through a VPN such as WireGuard or
Tailscale instead of opening port 22 to the internet. If the phone is lost,
remove its key from `~/.ssh/authorized_keys`.

## Workspace files

`muster open api` reads `~/.config/muster/workspaces/api.toml` and opens it as
a workspace. Like the config, the file must be your own.

```toml
name = "API work"

[[tab]]
name = "code"
dir = "~/src/api"

[[tab]]
host = "web1"
```

## Config

`~/.config/muster/config.toml`. It must be your own file and not writable by
group or others, or muster ignores it. Everything is optional:

```toml
prefix = "ctrl+b"
mouse = true
scrollback = 4000                       # lines kept per pane; about 3 kB each at 120 columns
osc52_write = true                      # may programs set the clipboard
clipboard = ["/usr/bin/wl-copy"]        # default: wl-copy, xclip or xsel

[sidebar]
visible = true
width = 24

[theme]                                 # "#rrggbb", "default" or 0 to 255
accent = "#7aa2f7"                    # the selected tab
accent_fg = "#161822"                 # text on it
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

Other top-level keys: `bell = false` silences the waiting bell,
`ssh = "/path/to/ssh"` picks the SSH program, and
`opener = ["/usr/bin/xdg-open"]` picks what opens web links.

Action names for `[keys]`: `help`, `detach`, `new_tab`, `close_tab`,
`next_tab`, `prev_tab`, `rename_tab`, `move_tab_left`, `move_tab_right`,
`toggle_sidebar`, `copy_mode`, `workspace_picker`, `new_workspace`,
`rename_workspace`, `close_workspace`, `reload_config`, `split_right`,
`split_down`, `focus_left`, `focus_down`, `focus_up`, `focus_right`,
`next_pane`, `prev_pane`, `close_pane`, `zoom`, `resize_mode`, `jump_blocked`,
`host_picker`, `swap_left`, `swap_down`, `swap_up`, `swap_right`,
`rename_pane`, `goto`, `edit_scrollback`.

The server log is `$XDG_RUNTIME_DIR/muster/default.log` (one per session). It never contains pane
content or keystrokes.

## Checks

`make check` runs these:

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
cargo audit
```

Longer runs:

```
cargo test --release -p muster --test pty nfr_measurements -- --ignored --nocapture
MUSTER_SOAK_SECONDS=600 cargo test --release -p muster-term --test soak -- --ignored --nocapture
```
