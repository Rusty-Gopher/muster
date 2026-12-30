# muster

A Linux terminal multiplexer for local shells, SSH hosts and Kubernetes. Detach and reconnect without stopping your work.

- **Workspaces** — Group tabs by project and split them into panes.
- **SSH** — Right-click a cluster to check CPU, memory and disk usage, open a grid or [review changed host keys](GUIDE.md#review-a-rebuilt-cluster) together.
- **Kubernetes and OpenShift** — Find failing pods, inspect logs and check cluster health.
- **Coding agents** — Jump to the agent waiting for your input.
- **Incidents** — Preview, then open cluster checks and SSH hosts in one workspace.
- **Runbooks** — Find, preview and confirm saved commands.

![Muster v0.14 tour showing tab actions, workspace creation, the optional cluster sidebar and SSH picker](assets/tui-tour.gif)

## Quick start

[Download v0.14.0 for Ubuntu 24.04+ or Debian 13+ (amd64)](https://github.com/Rusty-Gopher/muster/releases/download/v0.14.0/muster_0.14.0-1_amd64.deb) · [Verify and install](GUIDE.md#install) · [Portable Linux archive](https://github.com/Rusty-Gopher/muster/releases/download/v0.14.0/muster-v0.14.0-linux-x86_64.tar.gz) · [Checksums](https://github.com/Rusty-Gopher/muster/releases/download/v0.14.0/SHA256SUMS)

From a terminal outside Muster, run one of these commands.

```sh
muster                  # Workspaces without the cluster list
muster --fleet          # Same session with inventory clusters visible
muster -s lab --fleet   # Separate session with the cluster list
```

Right-click a tab for actions. Right-click a workspace and choose **New workspace** to switch straight to a new shell. Double-click its name to rename it.

Press **Ctrl+B**, then **q** to detach. Run `muster sessions` to pick a running or saved session, or to create one.

## Shortcuts

Press **Ctrl+B**, release both keys, then press one key below.

| Key | Action |
| --- | --- |
| `c` | Open a new tab |
| `v` or `-` | Split right or below |
| `s` | Choose an SSH host |
| `u` | Open a second SSH tab to the same host |
| `o` | Jump to a waiting agent |
| `?` | Search all shortcuts |

## Try it

- **Cluster sidebar** — Listing hosts opens no SSH connections. **Ctrl+B**, then **s** opens the host picker in either view.
- **[SSH inventory](GUIDE.md#ssh-inventory)** — Run `muster inventory init`, replace the example hosts, then press **Ctrl+B**, then **R** to reload.
- **[Cluster diagnostics](GUIDE.md#diagnostics)** — Run `muster kube pick kubectl` or `muster kube pick oc`. Choose a context, a namespace and **diagnose**.
- **[Incident workspace](GUIDE.md#incident-workspace)** — Run `muster incident oc CONTEXT NAMESPACE CLUSTER/HOST` to preview, then open.
- **[Runbooks](GUIDE.md#runbooks)** — Save commands in `runbooks.yaml`, then choose one with `muster runbook pick`.

[Full guide](GUIDE.md) · [Fresh settings](GUIDE.md#choose-or-create-a-session) · [SSH key recovery](GUIDE.md#fleet-checks-and-key-recovery) · [Agent setup](GUIDE.md#agent-status) · [Security](GUIDE.md#security)
