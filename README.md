# muster

A Linux terminal multiplexer for shells, SSH sessions, and coding agents.
Group tabs and split panes by project, jump to agents waiting for input,
and reconnect from another device.

![Muster tour showing split panes, live theme preview, sample agent states, output search, SSH hosts, a workspace template and Git review](assets/tui-tour.gif)

## Install

**Ubuntu 24.04+ or Debian 13+ (amd64)** — [Download the unsigned v0.9.0 package](https://github.com/Rusty-Gopher/muster/releases/download/v0.9.0/muster_0.9.0-1_amd64.deb) to Downloads, then verify and install it.

```sh
cd "$HOME/Downloads" &&
echo 'b16d62cea2a8aabe4b7fa4702f2d619716726c2ce19b22b788e178632cba1f0a  muster_0.9.0-1_amd64.deb' | sha256sum -c - &&
sudo apt install ./muster_0.9.0-1_amd64.deb
```

**Linux with Rust 1.97+**

```sh
cargo install --locked --git https://github.com/Rusty-Gopher/muster --tag v0.9.0 muster
```

[Portable archive, checksums and upgrade instructions](https://github.com/Rusty-Gopher/muster/releases/tag/v0.9.0)

## Quick start

Run `muster`. Press **Ctrl+B**, release both keys, then press **v** to split
right or **-** to split below. Use the same prefix for each shortcut.

| After Ctrl+B | Action |
| --- | --- |
| `?` | Search all shortcuts |
| `c` / `w` | Open a tab / switch workspaces |
| `f` / `z` | Float or zoom the focused pane |
| `{` / `}` / `i` | Go back or forward through panes / inspect the local process |
| `g` | Find panes by name, `/text` in scrollback, `@blocked` agents or `>split` commands |
| `o` | Jump to the next agent waiting for input |
| `s` | Pick an SSH host. Use `!` for production or Ctrl+O for an open connection |
| `t` / `b` / `R` | Preview themes / toggle the sidebar / reload config |
| `q` | Detach. Run `muster` again to reconnect |

## Project tools

**New in v0.9.0** · [SSH fleet](GUIDE.md#ssh-inventory) · [Kubernetes and OpenShift picker](GUIDE.md#cluster-checks) · [Monitoring](GUIDE.md#monitoring) · [Logs and local port forwarding](GUIDE.md#foreground-jobs)

Existing sessions keep their original servers. To try the upgrade, run `/usr/bin/muster -s release-090` outside Muster.

- **[Workspaces](GUIDE.md#project-workspaces)** — Save a split layout with `muster template new api`, preview it with `muster template show api`, then run `muster open api`.
- **[Agents and alerts](GUIDE.md#agent-status)** — Run `muster setup codex` or `muster setup claude` for status hooks. Enable desktop alerts or signal command completion with `muster done`. Verify permission requests in the agent.
- **[Search](GUIDE.md#search-and-commands)** — Search across workspaces or limit results to one. Open a match in copy mode.
- **[Appearance](GUIDE.md#appearance)** — Customize colors, status marks and key bindings in `~/.config/muster/config.toml`.
- **[Git](GUIDE.md#git)** — Check status with `muster git`, browse diffs with `muster review --view` (add `--staged` for the index), or list, create and open worktrees with `muster worktree` subcommands.
- **[Recovery](GUIDE.md#recovery)** — Preview saved layouts with `muster restore`, reopen conversations with `muster resume codex` or `muster resume claude`, and troubleshoot with `muster doctor`.
- **[Remote access](GUIDE.md#connect-from-a-phone)** — Run `ssh -t user@host muster` from a phone or another computer to take over the session.

Muster has no telemetry or network listener. Panes share your Linux account.
