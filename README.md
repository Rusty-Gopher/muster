# muster

A multi-tab terminal for Linux. Run shells and agents side by side, split panes,
and reconnect from another device. Agents can exchange messages through their own tools.

[Install](#install) · [Agent status](#agent-status) · [Search and commands](#search-and-commands) · [Git](#git) · [Recovery](#recovery)

**New in v0.6.0** · [Live theme picker](#appearance) · [Split workspace templates](#project-workspaces) · [Worktree picker and diff viewer](#git)

![Muster 0.5 tour showing split panes, floating view, process inspection, pane history, sample agent states, search and production SSH filtering](assets/tui-tour.gif)

## Install

**Ubuntu 24.04+ or Debian 13+ (amd64)** — [Download the package](https://github.com/Rusty-Gopher/muster/releases/download/v0.5.0/muster_0.5.0-1_amd64.deb) to Downloads. Verify the unsigned package before installing it.

```sh
cd "$HOME/Downloads" &&
echo 'bfe5f721064b32c31b62bc184c462fd9ded829e3706e6a6f4995277aafb926c6  muster_0.5.0-1_amd64.deb' | sha256sum -c - &&
sudo apt install ./muster_0.5.0-1_amd64.deb
```

Expect `muster 0.5.0`. Existing sessions keep running their original server.
Open a separate terminal outside Muster and run `/usr/bin/muster -s release-050`
to try the upgraded server without interrupting those sessions.

**Linux with Rust 1.97+**

```sh
cargo install --locked --git https://github.com/Rusty-Gopher/muster --tag v0.5.0 muster
```

[Checksums, upgrade instructions and portable archive](https://github.com/Rusty-Gopher/muster/releases/tag/v0.5.0)

## Start Muster

Open a terminal, type `muster`, and press **Enter**.
Press <kbd>Ctrl</kbd>+<kbd>B</kbd>, release both keys, then press <kbd>?</kbd> for help.
Use the arrow keys to scroll help, press `/` to filter by key or action,
and press `Esc` to close it. Use the same prefix before each shortcut below.

| Key after `Ctrl+B` | Action |
| --- | --- |
| `c` | Open a tab |
| `v` or `-` | Split right or below |
| `f` | Float the focused pane in a centered frame or restore the layout |
| `i` | Inspect the local foreground process group leader |
| `{` or `}` | Move back or forward through recent panes |
| `z` | Zoom the focused pane or return to the split layout |
| `w` | Switch workspaces |
| `s` | Choose an SSH host |
| `g` | Find a pane, agent, or command |
| `q` | Detach and leave the session running |

[Watch the detach and reconnect demo](assets/demo.gif)

## Project workspaces

To try pane navigation, split a tab with `Ctrl+B` then `v`. Run `top` in the
new pane. Use `Ctrl+B` then `f` twice to float it and return to the split.
Press `Ctrl+B` then `i` to see CPU time and memory, then `q` to quit `top`.
Use `Ctrl+B` then `{` to revisit the first pane and `Ctrl+B` then `}` to return.

### Save a reusable layout

From a terminal outside Muster, change to your project directory and run

```sh
muster template new backend
muster template show backend
muster -s preview-050 open backend
```

The first command creates `~/.config/muster/workspaces/backend.toml` once.
It sets up side-by-side code and test shells and a logs tab in that
directory. Edit the file to reuse the layout. In a split tab,
`tree = "v500 0 1"` divides panes 0 and 1 equally side by side.
Use `h500` for stacked panes. The ratio is in thousandths (100–900),
and `focus` is the initial pane index. A template supports up to 16 panes
per tab and 64 panes overall. Preview shows launch targets without starting
them. Review SSH destinations before opening a template.

The floating view keeps the same shell and hides other panes until you
toggle it off. Small screens use the full pane area. Inspection shows a
snapshot of PID, cumulative CPU seconds and resident MiB. For SSH, this
measures the local SSH process. Pane history holds up to 32 IDs in memory
and skips closed and disconnected panes.

In the SSH picker (`Ctrl+B` then `s`), type `!` to restrict results to
hosts marked as production in Muster. Use `Ctrl+O` to jump to an existing
open pane for the selected alias. Enter starts a new SSH session.

## Agent status

Press **`Ctrl+B` then `o`** to jump to the next pane waiting for input.
To see all agents, press **`Ctrl+B` then `g`** and type `@`.

| Tab mark | Status | Filter | Meaning |
| :---: | --- | --- | --- |
| `●` | Working | `@working` | The agent is processing a request. |
| `!` | Blocked | `@blocked` | The agent needs input or permission. |
| `✓` | Done | `@done` | The agent finished its turn. |

The agent list puts blocked panes first. On narrow screens the labels
are `WAIT`, `RUN` and `DONE`. The tab bar shows a waiting count when space
allows. Use `Ctrl+B` then `P` to name a pane. Type `@blocked api` to find
blocked panes matching “api” in their workspace, tab or pane label.
Use the arrow keys to select a pane and press **Enter** to open it.
The time beside each status shows how long the pane has been in that state
as of the last screen refresh.

### Enable status hooks

1. Run `muster setup codex` for Codex or `muster setup claude` for Claude Code.
2. Review the proposed changes. Enter `y` to install or press **Enter** to cancel.
3. Restart the agent in a Muster pane. In Codex, review the hooks with `/hooks`.

> [!NOTE]
> Any program in a pane can report a status. A mark may be stale or misleading.
> Check the request in the agent before granting permission. Muster never approves it for you.

### Desktop notifications

Start the local client with `MUSTER_NOTIFY=1 muster` to receive a generic alert
when a background pane requests attention.

- Alerts require `/usr/bin/notify-send` and `/usr/bin/timeout`. The terminal bell works without them.
- Muster sends at most one desktop alert every 10 seconds. Alerts omit pane content.
- Set `bell = false` in `~/.config/muster/config.toml` to silence both the bell and desktop alerts.

### Command completion

Set `completion_alerts = true` **above** any table headers in the config
and reload with `Ctrl+B` then `R`. Inside a pane, run `cargo test; muster done`
to signal completion regardless of the result, or `cargo test && muster done`
for success only. Switch tabs while the command runs. A hidden pane can
trigger one completion alert per session every ten seconds. The usual bell
and desktop settings apply. Any pane can report completion, so check the
actual exit status before acting.

## Search and commands

Press `Ctrl+B` then `g` to open the picker. Use the arrow keys and **Enter** to
select a result, or **Esc** to cancel.

| Type | Action |
| --- | --- |
| `logs` | Find a workspace, tab, or pane by name |
| `@` | List panes reporting agent status |
| `/retry` | Press **Enter** to search retained output, then **Enter** on a match to open copy mode |
| `>split` | Find split commands and see their current key bindings |

After typing `/text`, press **Enter** to search all workspaces or **Ctrl+W**
to search the current workspace. Use **n** and **N** or the arrow keys to
select a row. **Enter** opens the result in copy mode with the match
underlined. **Esc** cancels the search.

Search rotates among panes, starting at the newest rows in each. It returns
up to 100 matching rows in total, one literal match per row. Matches cannot
span wrapped rows and can expire as output scrolls away. Closing panes,
tabs, or workspaces and approving clipboard requests require their explicit shortcuts.

## Appearance

Press **Ctrl+B** then lowercase **t** to choose a theme. Preview with ↑ and ↓
or j and k. The star marks the saved preset. Enter saves the selection to
`config.toml` and Esc cancels. Custom colors still take precedence.
Uppercase **T** renames a tab. If you already use `t` for another action,
bind `theme_picker` to a free key in `[keys]`.

The default dark theme uses mint for focus and amber for waiting panes.
On the left, **›** marks the current workspace. When space permits, the
sidebar lists panes reporting agent status in that workspace. Panes needing
input come first. Click a name or status to focus that pane. Use
`Ctrl+B` then `g` and type `@` to see the full list across workspaces.
Status comes from pane output. Check the actual prompt before acting.

With the sidebar visible and at least 24 rows, the footer shows your
workspace, tab number, pane count and help shortcut. Press `Ctrl+B` then
`b` to hide both. Shorter windows give the footer row back to the shell.

In `~/.config/muster/config.toml`, choose `dark` (default), `light`, `contrast`
or `terminal`. The terminal preset uses your terminal's default bar colors.
Press `Ctrl+B` then `R` to reload.

```toml
[theme]
preset = "contrast"
ascii_marks = true
# Optional color overrides accept 0 through 255, "#rrggbb" or "default".
# accent = 11
```

ASCII status marks use `*` for working, `!` for blocked and `+` for done.
Colors can be set individually with `accent`, `accent_fg`, `bar_fg`, `bar_bg`,
`sidebar_bg`, `waiting` and `dim`. These settings leave pane content unchanged.

## Git

Run these commands in a trusted working directory. Muster runs Git on demand.
Git may run configured content filters.

| Command | Action |
| --- | --- |
| `muster git` | Show the branch and number of changed entries |
| `muster review` | Show unstaged changes to tracked files |
| `muster review --staged` | Show staged changes |
| `muster review --view` | Browse a read-only diff. Add `--staged` to review the index. |
| `muster worktree pick` | Choose a registered worktree and press Enter to open a shell |
| `muster worktree list` | List local worktree roots |
| `muster worktree open PATH` | Start a shell in a worktree. Run `exit` to return. |
| `muster worktree new feature/search ../search` | Create a branch at HEAD and check it out in a new directory |

Status counts an untracked directory once and excludes submodules. Review
omits untracked files, summarizes binary changes, disables external diffs and
text conversion, and limits output to 512 KiB. The interactive views
use arrows or `j/k` to move, `h/l` to pan, Space and `b` to page, and `q` to
exit. In a diff, `n/N` jump between hunks. Plain review remains pipeable.

Worktrees share your account and repository. Uncommitted changes stay in
the original worktree. Muster never merges or removes worktrees.

## Recovery

After reboot, `muster restore` previews the last saved layout without
starting processes. Run `muster` to open the session. In the intended
project pane, run `muster resume codex` or `muster resume claude` to choose
a conversation in the agent's picker. Append a session UUID to request
a specific conversation. The agent checks availability. Muster never
stores transcripts or replays shell commands. SSH reconnection stays manual.

## Security

No telemetry or network listener. Muster redraws terminal output and gives
agents no API to control other tabs. They still share your Linux account.

## Connect from a phone

In Termux or another SSH client, run `ssh -t user@host muster`.
You take over the session from your desktop. Detach to keep it running.
