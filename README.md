# muster

Linux terminal multiplexer for shells, SSH fleets, coding agents, and Kubernetes.

![Muster v0.9 demo — split panes, agents, SSH fleets, cluster checks, logs, port forwarding and Git with fictional data](assets/tui-tour.gif)

## Install

- **Ubuntu 24.04+ / Debian 13+ · amd64** — [Download v0.10.0](https://github.com/Rusty-Gopher/muster/releases/download/v0.10.0/muster_0.10.0-1_amd64.deb) · [Verify and install](GUIDE.md#install)
- **Linux** — [Portable archive](https://github.com/Rusty-Gopher/muster/releases/download/v0.10.0/muster-v0.10.0-linux-x86_64.tar.gz) · [Checksums](https://github.com/Rusty-Gopher/muster/releases/download/v0.10.0/SHA256SUMS) · [Rust build](GUIDE.md#install)
- **Start or reconnect** — `muster` · **New session** — `muster -s lab` · **Diagnostics** — `muster doctor`
- **New session with default settings** — `XDG_CONFIG_HOME="$(mktemp -d)" muster -s fresh-$(date +%s)`

## SSH and cluster commands

- [Example inventory](examples/inventory.example.yaml) · Replace fictional hosts before connecting.
- [Cluster checks](GUIDE.md#cluster-checks) · Replace `demo` and `apps` with your context and namespace.

| Task | Command |
| --- | --- |
| [Create an inventory](GUIDE.md#ssh-inventory) | `muster inventory init` |
| Validate or list hosts | `muster inventory validate` · `muster fleet list` |
| Open one host | `muster ssh demo-lab/master-0` |
| [Check SSH access](GUIDE.md#fleet-checks-and-key-recovery) | `muster fleet health demo-lab` |
| Review changed keys | `muster fleet keys demo-lab/master-0` |
| [Find saved commands](GUIDE.md#runbooks) | `muster runbook list health` |
| Open a grid | `muster fleet open demo-lab --layout grid` |
| Browse OpenShift or Kubernetes | `muster kube pick oc` · `muster kube pick kubectl` |
| Preview a query offline | `muster kube plan oc demo apps pods` |
| [Troubleshoot a namespace](GUIDE.md#diagnostics) | `muster kube run oc demo apps diagnose` |
| Check pods | `muster kube run oc demo apps pods` |
| [Monitor node health](GUIDE.md#monitoring) | `muster kube run oc demo apps health \| muster monitor demo-lab nodes` |
| Check CPU and memory | `muster kube run oc demo apps metrics` |
| [Follow logs](GUIDE.md#foreground-jobs) | `muster kube run oc demo apps follow api-0` |
| Forward a local port | `muster kube run oc demo apps forward api-0 8080:80` |

- **Ctrl+C** stops a foreground job. Detaching leaves it running.

## Shortcuts

| Press Ctrl+B, then | Action |
| --- | --- |
| `?` · `g` | Search shortcuts · [Find panes, output, agents, or commands](GUIDE.md#search-and-commands) |
| `c` · `w` | New tab · Switch [workspaces](GUIDE.md#project-workspaces) |
| `v` · `-` | Split right · Split below |
| `f` · `z` · `i` | Float · Zoom · Inspect process |
| `u` | Duplicate the focused SSH connection in a new tab |
| `s` · `o` | Pick an SSH host · Jump to a [waiting agent](GUIDE.md#agent-status) |
| `t` · `b` · `R` | [Preview themes](GUIDE.md#appearance) · Toggle sidebar · Reload config |
| `q` | Detach |

[Guide](GUIDE.md) · [Git and worktrees](GUIDE.md#git) · [Recovery](GUIDE.md#recovery) · [Remote access](GUIDE.md#connect-from-a-phone) · [Security](GUIDE.md#security)
