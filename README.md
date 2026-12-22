# muster

A multi-tab terminal for Linux. Run shells and agents side by side, split panes,
and reconnect from another device. Agents can exchange messages through their own tools.

![Switching tabs, splitting panes and reconnecting to a sample session](assets/demo.gif)

## Install

**Ubuntu 24.04+ or Debian 13+ (amd64)** — [Download the package](https://github.com/Rusty-Gopher/muster/releases/download/v0.1.1/muster_0.1.1-1_amd64.deb) to Downloads, then run

```sh
sudo apt install "$HOME/Downloads/muster_0.1.1-1_amd64.deb"
```

**Linux with Rust 1.97+**

```sh
cargo install --locked --git https://github.com/Rusty-Gopher/muster --tag v0.1.1 muster
```

[Checksums, upgrade instructions and portable archive](https://github.com/Rusty-Gopher/muster/releases/tag/v0.1.1)

## Start Muster

Open a terminal, type `muster`, and press **Enter**.
Press `Ctrl+B ?` for shortcuts or `Ctrl+B q` to detach.

## Safe by design

No telemetry or network listener. Muster redraws terminal output and gives
agents no API to control other tabs. They still share your Linux account.

## From your phone

In Termux or another SSH client, run `ssh -t user@host muster`.
You take over the session from your desktop. Detach to keep it running.

## Agent status

Run `muster setup codex` or `muster setup claude` to preview optional hooks.
Confirm to install, then restart the agent. Review Codex hooks with `/hooks`.
Status marks reflect events reported by the pane. They can be stale or spoofed.
They never grant permission or approve a command.

Press `Ctrl+B g`, then type `@` to show panes reporting agent status.
Filter with `@blocked` or `@working` and press Enter to jump. Each row
shows time since the last status change as of the latest redraw.

Use `MUSTER_NOTIFY=1 muster` on a local desktop to add generic notifications
to background permission bells. Requires /usr/bin/notify-send and /usr/bin/timeout.
Alerts are limited to one every ten seconds. The terminal bell still works
without either helper. Set `bell = false` to silence both.

Run `muster git` in a trusted working directory to see the branch and
number of changed Git status entries. Untracked directories count once.
Submodules are excluded. This runs only on demand and uses system Git
and GNU timeout. Git can use configured content filters.

For global search press `Ctrl+B g`, type `/text` and press Enter. Use arrows
and Enter to jump into copy mode, or Esc to cancel. Results show the newest
literal match per pane (up to 100 panes) in live memory. Matches cannot span
wrapped rows and can expire as new output arrives.

Press `Ctrl+B g`, then type `>` and part of an action name. The command
palette shows current bindings. Use arrows and Enter to run a command.
Closing panes, tabs or workspaces and approving clipboard requests still
require their explicit bindings.

`muster worktree list` shows local worktree roots. Use
`muster worktree open PATH` to start a shell there in the current pane.
Exit that shell to return. Worktrees share your account and Git repository.

`muster worktree new feature/search ../search` creates a fresh branch at
HEAD in a new directory. Uncommitted changes stay in the original worktree.
Use only with trusted repositories. Muster never merges or removes worktrees.

Run `muster review` inside the worktree to inspect unstaged tracked changes,
or `muster review --staged` for the index. Pipe to `less` for navigation.
Both views disable external diffs and text conversion and refuse more than
512 KiB of output. Binary files are summarized. Untracked files are omitted.

## Recovery

After reboot, `muster restore` previews the last saved layout without
starting processes. Run `muster` to open the session. In the intended
project pane, run `muster resume codex` or `muster resume claude` to choose
a conversation in the agent's picker. Append a session UUID to request
a specific conversation. The agent checks availability. Muster never
stores transcripts or replays shell commands. SSH reconnection stays manual.
