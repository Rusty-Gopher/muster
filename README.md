# muster

A multi-tab terminal for Linux. Run shells and agents side by side, split panes,
and reconnect from another device. Agents can exchange messages through their own tools.

[Install](#install) · [Agent status](#agent-status) · [Search and commands](#search-and-commands) · [Git](#git) · [Recovery](#recovery)

![Muster TUI tour with sample agent states, split panes, cross-pane search, the command palette, workspace and SSH pickers, and default shortcuts](assets/tui-tour.gif)

## Install

The links below install the published v0.2.0 release. To try the v0.3.0
features described here from this checkout, build with Rust 1.97+ and use
a separate session so your running server stays untouched.

```sh
cargo build --release --locked
./target/release/muster -s preview
```

**Ubuntu 24.04+ or Debian 13+ (amd64)** — [Download the package](https://github.com/Rusty-Gopher/muster/releases/download/v0.2.0/muster_0.2.0-1_amd64.deb) to Downloads, then run

```sh
sudo apt install "$HOME/Downloads/muster_0.2.0-1_amd64.deb"
```

**Linux with Rust 1.97+**

```sh
cargo install --locked --git https://github.com/Rusty-Gopher/muster --tag v0.2.0 muster
```

[Checksums, upgrade instructions and portable archive](https://github.com/Rusty-Gopher/muster/releases/tag/v0.2.0)

## Start Muster

Open a terminal, type `muster`, and press **Enter**.
Press <kbd>Ctrl</kbd>+<kbd>B</kbd>, release both keys, then press <kbd>?</kbd> for help.
Use the arrow keys to scroll help, press `/` to filter by key or action,
and press `Esc` to close it. Use the same prefix before each shortcut below.

| Key after `Ctrl+B` | Action |
| --- | --- |
| `c` | Open a tab |
| `v` or `-` | Split right or below |
| `z` | Zoom the focused pane or return to the split layout |
| `w` | Switch workspaces |
| `s` | Choose an SSH host |
| `g` | Find a pane, agent, or command |
| `q` | Detach and leave the session running |

[Watch the detach and reconnect demo](assets/demo.gif)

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
Colors can be set individually with `accent`, `accent_fg`, `bar_fg`, `bar_bg`
and `dim`. These settings leave pane content unchanged.

## Git

Run these commands in a trusted working directory. Muster runs Git on demand.
Git may run configured content filters.

| Command | Action |
| --- | --- |
| `muster git` | Show the branch and number of changed entries |
| `muster review` | Show unstaged changes to tracked files |
| `muster review --staged` | Show staged changes |
| `muster worktree list` | List local worktree roots |
| `muster worktree open PATH` | Start a shell in a worktree. Run `exit` to return. |
| `muster worktree new feature/search ../search` | Create a branch at HEAD and check it out in a new directory |

Status counts an untracked directory once and excludes submodules. Review
omits untracked files, summarizes binary changes, disables external diffs and
text conversion, and limits output to 512 KiB. Pipe to `less` for navigation.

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
