# Muster

A Linux terminal multiplexer for local shells, SSH fleets and Kubernetes. Keep each cluster in its own workspace and reconnect after you detach.

[Download v0.15.1](https://github.com/Rusty-Gopher/muster/releases/tag/v0.15.1) · [Install or upgrade](GUIDE.md#install) · [Full guide](GUIDE.md)

## Start a session

Run `muster` to open or reconnect to your default session. For a named session, run `muster -s lab`.

Press **Ctrl+B**, release both keys, then press a shortcut.

| Key | Action |
| --- | --- |
| `?` | Search keyboard shortcuts |
| `c` | Open a tab |
| `v` / `-` | Split right or below |
| `w` | Switch workspaces |
| `q` | Detach and leave shells running |

Run `muster --help` for commands or `muster sessions` to choose a session.

## Open a fleet

1. Press **Ctrl+B**, then **a** to find a cluster, even with the sidebar hidden.
2. On first use, press **Enter** to add a cluster. Save it, press **Ctrl+B** then **Shift+R** to reload, and reopen the picker.
3. Type part of a cluster name and press **Enter**. Choose an action below.

| Key | Action |
| --- | --- |
| `g` / `t` | Connect all SSH hosts in a grid or separate tabs |
| `r` | Filter hosts by role, mark with Tab, then open a grid with Ctrl+G |
| `f` / `h` | View CPU, memory and disk usage or check SSH access |
| `n` / `p` | List Kubernetes nodes or pods |

![Choosing an SSH fleet, filtering workers and switching to a Kubernetes cluster](assets/tui-tour.gif)

Use **+ Add cluster** to extend your inventory. **Import inventory** replaces the whole file.

## Where files live

Muster uses `~/.config/muster/` by default. No project checkout is needed.

| File | Contents |
| --- | --- |
| `inventory.yaml` | All named clusters, hosts and Kubernetes references |
| `config.toml` | Preferences and shortcuts |
| `runbooks.yaml` | Saved commands |
| `workspaces/*.toml` | Reusable layouts |
| `backups/` | Private copies of settings and inventories |

Run `muster config status` to check paths or `muster inventory path` for the exact inventory file.

[Inventory examples](GUIDE.md#ssh-inventory) · [Runbooks](GUIDE.md#runbooks) · [Coding agents](GUIDE.md#agent-status) · [Security](SECURITY.md)
