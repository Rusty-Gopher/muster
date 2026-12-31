# Muster

A Linux terminal multiplexer for local shells, SSH fleets and Kubernetes. Keep each cluster in its own workspace and reconnect after you detach.

[Download v0.15.0](https://github.com/Rusty-Gopher/muster/releases/tag/v0.15.0) · [Install or upgrade](GUIDE.md#install) · [Full guide](GUIDE.md)

## Open a fleet

1. Run `muster`. Press **Ctrl+B**, release, then press **a**.
2. On first use, press **Enter** to add a cluster. Save it, press **Ctrl+B** then **Shift+R** to reload, and reopen the picker.
3. Type part of a cluster name and press **Enter**. Choose an action below.

| Key | Action |
| --- | --- |
| `g` / `t` | Connect all SSH hosts in a grid or separate tabs |
| `r` | Filter hosts by role, mark with Tab, then open a grid with Ctrl+G |
| `f` / `h` | View CPU, memory and disk usage or check SSH access |
| `n` / `p` | List Kubernetes nodes or pods |

![Choosing an SSH fleet, filtering workers and switching to a Kubernetes cluster](assets/tui-tour.gif)

## Manage several clusters

- Click **+ Add cluster** for each fleet. **Import inventory** replaces the whole file.
- **Ctrl+B** then **a** finds any cluster, even with the sidebar hidden. Browsing opens no connections.
- **Ctrl+B** then **w** switches workspaces. **Ctrl+B** then **q** detaches. Run `muster` to reconnect.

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
