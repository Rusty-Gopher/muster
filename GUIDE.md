# Muster guide

[Quick start](README.md) · Run `muster --help` for commands or press **Ctrl+B**, then **?** for shortcuts.

| Task | Topics |
| --- | --- |
| Get started | [Install](#install) · [Sessions](#start-muster) · [Shortcuts](#keyboard-shortcuts) · [Appearance](#appearance) |
| Work locally | [Workspaces](#project-workspaces) · [Agents](#agent-status) · [Search](#search-and-commands) · [Git](#git) |
| Manage hosts | [Add a cluster](#add-your-first-cluster) · [Inventory format](#inventory-format) · [Fleet actions](#fleet-checks-and-key-recovery) · [Runbooks](#runbooks) |
| Check clusters | [Kubernetes and OpenShift](#cluster-checks) · [Diagnostics](#diagnostics) · [Incidents](#incident-workspace) · [Monitoring](#monitoring) |
| Maintain Muster | [Backups](#settings-and-backups) · [Recovery](#recovery) · [Security](#security) · [Phone access](#connect-from-a-phone) · [Releases](#git-and-releases) |

## Install

For v0.15.1 from this checkout, use Linux with Rust 1.97+ and run `cargo install --locked --path crates/cli`. Check which binary your shell uses with `command -v muster` and `muster --version`.

For Ubuntu 24.04+ or Debian 13+ (amd64), use the matching package and checksum from [Muster releases](https://github.com/Rusty-Gopher/muster/releases) for your version. Run these commands in the directory containing both files.

```sh
sha256sum -c muster_0.15.1-1_amd64.deb.sha256 &&
sudo apt install ./muster_0.15.1-1_amd64.deb
```

## Start Muster

**Upgrading to v0.15.1** keeps your existing inventory, settings and runbooks in place. No conversion is needed. Use a new session name such as `muster -s preview151` to try the new build while your existing shells run. If prompted about an older server, Enter retains it. Restarting closes its panes. Run `muster config status` in a new pane to check file locations and versions.

From a terminal outside Muster, run `muster` for the default session or
`muster -s lab` for a named session. An unused name starts a new session.
Reuse the name to reconnect. Press **Ctrl+B**, then **q** to detach.
Run `muster -s lab ls` to list that session’s workspaces and tabs.

### Choose or create a session

```sh
muster sessions                      # Pick a session, or create one
muster sessions list                 # Print the list
muster sessions new lab              # Create and open a session
muster sessions new clean --fresh    # The same, with default settings
```

The picker shows running sessions and saved layouts that are not running.
Use the arrow keys, `/` to filter, **Enter** to choose and `q` to leave. A saved
session shows its layout and asks before it starts. Looking at the list
starts nothing. Sessions cannot be renamed.

Sessions normally share your settings. With `--fresh` a session has settings of
its own, for Muster only. Programs inside it still see your usual files. Its
settings go away when you stop the session with `muster kill-server`.

### Keyboard shortcuts

Press <kbd>Ctrl</kbd>+<kbd>B</kbd>, release both keys, then press <kbd>?</kbd> for help.
Use the arrow keys to scroll help, press `/` to filter by key or action,
and press `Esc` to close it. Use the same prefix before each shortcut below.

| Key after `Ctrl+B` | Action |
| --- | --- |
| `a` | Find a cluster or start setup |
| `F` | Toggle clusters and remember the choice |
| `R` | Reload settings and inventory |
| `c` | Open a tab |
| `v` or `-` | Split right or below |
| `f` | Float the focused pane in a centered frame or restore the layout |
| `i` | Inspect the local foreground process group leader |
| `{` or `}` | Move back or forward through recent panes |
| `z` | Zoom the focused pane or return to the split layout |
| `w` | Switch workspaces |
| `s` | Choose an SSH host |
| `u` | Duplicate the focused SSH connection |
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
muster -s preview-090 open backend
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
Click **+ workspace** or right-click a workspace and choose **New workspace**
to create and switch to it immediately. Double-click its name to rename it.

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

If a saved layout cannot be read back, Muster starts without it and keeps the
file as `NAME.layout.toml.saved-NUMBER` in `~/.local/state/muster`. Your old layout
is never overwritten.

## Security

No telemetry or network listener. Muster redraws terminal output and gives
agents no API to control other tabs. They still share your Linux account.

## Connect from a phone

In Termux or another SSH client, run `ssh -t user@host muster`.
You take over the session from your desktop. Detach to keep it running.

## SSH inventory

The cluster list appears by default in ordinary sessions. **Ctrl+B**, then **Shift+F** toggles it immediately. From outside, `muster --fleet` shows it and `muster --no-fleet` hides it. Both choices persist in `fleet.visible` beside your inventory. An explicitly hidden sidebar takes priority on ordinary startup. Listing hosts opens no connections.

### Choose a fleet inside Muster

Press **Ctrl+B**, then **a**. Type to filter names, move with the arrow keys and press **Enter** for actions. With an empty inventory, Enter starts setup. **Esc** cancels. The picker also works with a hidden sidebar. Use **g** for an SSH grid or **t** for tabs. Repeat for another cluster, then switch workspaces with **Ctrl+B**, then **w**. Kubernetes-only entries omit SSH actions.

Use **+ Add cluster** to extend the shared inventory. Keep SSH keys in OpenSSH and Kubernetes credentials in your kubeconfig.

### Add your first cluster

1. Click **+ Add cluster** or run `muster setup` in a shell. Use a regular session for shared setup.
2. Choose SSH hosts, Kubernetes / OpenShift, or both. For SSH, enter one host at a time and finish with an empty host name. To reuse OpenSSH settings, choose **Import SSH aliases** and select literal names. OpenSSH keeps managing keys and connection details.
3. Choose `oc` or `kubectl` for Kubernetes. Select a host to run the client remotely or press Enter to use a local client. Enter the absolute path of a trusted kubeconfig on that machine. **Import kubeconfig context** lets you select a local context. Muster stores the reference and leaves credentials in place.
4. Review the generated entry. Use **s** to save or **t** to save and test. Tests use strict SSH host verification and list Kubernetes namespaces. A failed test leaves the saved entry available for editing.
5. Press **Ctrl+B**, then **Shift+R** to reload each running session. Right-click the cluster to open its menu. Close affected SSH panes before reloading changed host definitions.

### Settings and backups

Use **Settings** or `muster config status` to check paths, file validity and counts. `muster config path` prints the preferences path. `muster inventory path` prints the inventory path. Set an absolute `XDG_CONFIG_HOME` before starting Muster to override the default `~/.config` location.

```sh
muster cluster add
muster cluster kube lab
muster cluster test lab
muster cluster edit lab
muster cluster remove lab
muster inventory import /path/to/inventory.yaml
muster inventory edit
muster config edit
muster config backup
```

The edit commands use `VISUAL`, `EDITOR` or `vi` on a draft. Muster validates edits and keeps a private copy of the previous file under `backups/` before replacing it. Imports replace a whole file after confirmation if it already exists. To recover an inventory or runbook, import the corresponding backup. A manual backup covers preferences, inventory, runbooks and fleet visibility. Keep these files private.

### Inventory format

Each name under `clusters` identifies a fleet. Ordinary sessions share this file.

```yaml
version: 1
clusters:
  lab:
    hosts:
      web:
        machine: web-01
        address: 192.0.2.10
        role: worker
  staging:
    kubernetes:
      client: kubectl
      context: staging
```

Kubernetes-only clusters use a `kubernetes` block without `hosts` or `via`. Older versions require SSH hosts in each cluster. Back up before adding Kubernetes-only entries if you plan to downgrade.

![Demo fleet showing a fictional SSH route, machine identity and a split workspace](assets/fleet.gif)

For manual configuration, start with the [example inventory](examples/inventory.example.yaml).
Keep your own file at `~/.config/muster/inventory.yaml` or under
`$XDG_CONFIG_HOME/muster`. Use mode 0600. The file must belong to you and
must not be writable by your group or others. Run `muster inventory validate` after editing.

```sh
muster inventory init
# Replace the fictional entries in the new file before connecting.
muster inventory validate
muster inventory list
muster inventory show demo-lab/master-0
```

The version 1 reader supports the example's YAML subset. Use two spaces per
level, plain unquoted values, and inline tags such as `[db, vip]`. Start with
`version: 1` and `clusters:`. Put cluster defaults before `hosts:`. Use
lowercase letters, digits, underscores and dashes for cluster and host names
(up to 32 characters). Define up to 128 clusters and 500 hosts total.

- Each host needs `machine`, `role` and `address` (DNS name, SSH alias, IPv4 or IPv6).
  The machine name must be unique within its cluster.
- Optional defaults are `environment`, `site`, `user`, `port`, `jump_host` and
  `color` (0–255). Override them per host. Use an SSH alias or
  `user@bastion.example.invalid:2222` for the jump host. OpenSSH handles trust
  and authentication. Verify changed keys independently before reconnecting.
- Mark production with `environment: production` or `prod`. The footer shows
  the configured destination. It cannot verify nested SSH sessions.
  A filled dot means an SSH process is open. An × marks a disconnected pane.
- Reload with **Ctrl+B R**. Invalid edits leave the running inventory intact.
  Close affected SSH panes before changing their mappings.

Click a cluster to collapse it or a machine to focus or open it. In **Ctrl+B s**,
search by cluster, name, machine, role, address, environment, site or tag.
Use **Ctrl+D** for details, **Ctrl+O** to focus, or **Enter** for a new tab.
Mark multiple hosts with **Tab**, then use **Enter** for tabs, **Ctrl+G**
for a grid, or **Ctrl+T** and **Ctrl+V** for horizontal and vertical layouts.

```sh
muster -s lab ssh demo-lab/master-0
muster -s lab fleet open demo-lab --role control-plane --layout grid
muster -s lab
```

The first two commands create workspaces. The last attaches to the session.
Choose up to 64 tabs or 16 split panes. Existing SSH aliases still work.
Templates accept `host = "demo-lab/master-0"`.

## Fleet checks and key recovery

Press **Ctrl+B**, then **u**, or right-click a tab and choose **Duplicate SSH tab**.
This opens a second connection to the focused pane’s destination. Running
commands, remote working directories and environment changes stay in the original shell.

Choose a cluster with **Ctrl+B**, then **a**, or right-click it under **CLUSTERS**. Click an action or press its letter.
Escape dismisses the menu. Right-click a single host for its dashboard,
SSH health and key review prompts.

| Key | Cluster action |
| --- | --- |
| f | Fleet dashboard |
| h / k / i | SSH health, key review or inventory |
| g / t | Open new SSH connections in a grid or tabs |
| r | Filter cluster hosts by role or other details, mark with Tab, then Ctrl+G for a grid |
| o / n / p | Cluster explorer, nodes or pods |
| c / e / d | OpenShift operators, events or diagnostics |
| b | Pick or add a runbook for this cluster |
| a / u | Test connections or configure Kubernetes |
| m / x | Edit or remove this cluster |

Inside Muster, use the sidebar for grids and tabs. Run `muster fleet open`
from a separate terminal. Dashboard and health commands work in a local
Muster pane too.

The dashboard uses strict batch SSH and a fixed Linux shell script. Each
row shows CPU busy time over one second, memory usage from MemAvailable,
and usage of the filesystem containing /var. This covers writable storage
on CoreOS systems with an immutable root. Total time includes SSH setup
and sampling. A dash means unavailable. Type **r** and Enter to refresh,
or just Enter to close. Noninteractive runs print one snapshot.

If Kubernetes is missing, the explorer offers setup or a single use of local oc.
To associate a cluster with a client, add an optional block before
`hosts` in inventory.yaml, then reload with Ctrl+B R.

```yaml
    kubernetes:
      client: oc
      via: provisioner
      kubeconfig: /home/admin/cluster/auth/kubeconfig
      context: admin
```

All four fields are optional. Use oc or kubectl. Omit via for a local
client, or name a host in this cluster. The absolute kubeconfig path
belongs to that machine. Only use trusted kubeconfigs. Omit context
to choose interactively. The standalone kube picker keeps its own flags.

From a local shell, use

```sh
muster fleet dashboard demo-lab
muster fleet health demo-lab
muster fleet keys demo-lab/master-0
muster fleet keys demo-lab
```

Health runs the remote command `true` using system OpenSSH in batch mode
with strict host checking. Times include authentication and command startup.
Each host has eight seconds to answer and eight hosts are checked at once. Use
`--jobs N` for 1 to 32. Results appear as they arrive and the command fails if
any host does. Ctrl+C stops every check. For periodic
checks, run `watch -n 60 muster fleet health demo-lab` and stop with Ctrl+C.
OpenSSH still reads your configuration, including jump host settings.

### Connect after a rebuild

Open an inventory host as usual. For a known Ed25519 host, Muster makes
one extra read-only SSH connection before interactive system OpenSSH login.
If the key changed, compare the full new SHA256 fingerprint with the one
from the machine console. **Press R, then Enter** to replace the saved keys
and connect with strict checking. You can also paste the trusted fingerprint
and press Enter. **Enter alone cancels** without connecting or writing.
Authentication failures no longer trigger key review.

First connections, unsupported configurations and failed probes go through
normal OpenSSH, so you may still see its warnings. For older entries without
an Ed25519 key, use the explicit review below.

### Review a rebuilt cluster

Right-click the cluster and choose **k**, or run `muster fleet keys demo-lab`.
Muster scans destinations in turn and groups the changed fingerprints.
Verify **every** new fingerprint independently. Press **R**, then **Enter**
once to replace all listed changes together. Failed checks are skipped and
reported as errors. To approve only some hosts, cancel with Enter and run
`muster fleet keys demo-lab/master-0` for each verified host. Fleet review
does not start login sessions.

Review uses the same inventory route as login. Set `jump_host`
once per cluster or override it on a host. Set `jump_host: none` for a
direct connection when the cluster uses a gateway.

```yaml
version: 1
clusters:
  demo-lab:
    jump_host: operator@gateway.example.invalid:2222
    hosts:
      app:
        machine: rack-a
        role: worker
        address: app.internal.example.invalid
        port: 2201
      local:
        machine: rack-b
        role: management
        address: 192.0.2.10
        jump_host: none
```

Press **Ctrl+B**, then **R** after editing the inventory. Run
`muster fleet keys demo-lab/app` to review one destination. Append `--check` to
display the fingerprints without prompting or writing. A successful check
means retrieval succeeded, even if the key changed. Muster checks
the route with `ssh -G` and uses OpenSSH’s local `KnownHostsCommand` to
obtain the destination key before target authentication. The gateway must
already be trusted, allow SSH forwarding and support noninteractive login.
It needs no shell or helper.
If the gateway fails, Muster never retries directly or replaces gateway keys.

A scan alone cannot establish identity. Approval replaces all listed keys
for each changed address and port with its verified Ed25519 key. Muster
saves one private `known_hosts.muster-*.bak` next to `~/.ssh/known_hosts`
before replacing the file. If the inventory target or saved keys change
during review, start again.

Use OpenSSH directly for first connections, changed gateway keys, aliases
that rewrite the destination, shared entries, certificate authorities and custom
trust files. Review requires a regular user-owned file (up to 1 MiB) and a private, user-controlled SSH directory.
No scan runs at startup or on sidebar redraw.

## Runbooks

Use `muster runbook add` and name the entry `cluster/name`. Alternatively, `muster runbook init` creates a local disk example, `muster runbook edit` opens a draft and `muster runbook import FILE` loads a trusted file. You can also create `~/.config/muster/runbooks.yaml` manually (or use `$XDG_CONFIG_HOME/muster`).
Keep it private with `chmod 600`. Use a simple YAML mapping with one command
per line. Adjust absolute executable paths and contexts for your machine.

```yaml
demo-lab/health: /usr/bin/oc --context=demo get clusteroperators
demo-lab/warnings: /usr/bin/kubectl --context=demo -n apps get events --field-selector=type=Warning
local/disk: /usr/bin/df -h
```

```sh
muster runbook pick
muster runbook list health
muster runbook show demo-lab/health
muster runbook run demo-lab/health
```

In the picker, press `/` to search and **Enter** to preview. Nothing runs until you
type the full name. If the file changed since the preview, nothing runs.

Search matches names and command text. Each name has a scope and a label.
A matching production inventory cluster adds a warning, and so does a scope that
is not in your inventory. The scope is a label, so check the actual target in the command. Type the full name to run the
previewed program locally with your permissions. Leave credentials out of
commands. Only use trusted files and programs.

Use up to 256 entries. Arguments are separated by spaces. Quotes, expansion,
pipes and redirection are unsupported. Commands are limited to 1024 ASCII
characters. The file must belong to you and deny group and other writes.

## Cluster checks

Sidebar cluster actions, `kube pick` and `kube run` can start a cluster client. Starting
Muster, opening an inventory or moving the selection makes no cluster requests.
Use a trusted client and kubeconfig. Clients can run configured credential
helpers. Local clients are found in `~/.local/bin`, `/usr/local/bin`,
`/usr/bin` or `/bin`.

```sh
muster kube pick oc
muster kube run kubectl demo default pods
muster kube run oc demo apps logs api-0 app
muster kube pick --via demo-lab/provisioner --kubeconfig cluster/config oc
```

The picker lists contexts first. Enter requests namespaces, then select a
resource and press Enter to fetch it. For a pod, choose its description,
logs or previous logs. Use arrows to scroll, Space to page and q to go back.
Select the resource again for a new snapshot. Each read is limited to 20
seconds and 1 MiB. Requests pass an explicit context and namespace without
changing your defaults.

With `--via`, the installed client runs at the named SSH destination.
Use the kubeconfig path on that machine. SSH requires an existing trusted
host key and noninteractive authentication. The kubeconfig stays there.

Preview commands locally with an explicit context and namespace. These
previews do not start a client, change your current context or open a port.

```sh
muster kube plan oc contexts
muster kube plan oc demo default nodes
muster kube plan kubectl demo default previous api-0 app
muster kube plan kubectl demo default forward api-0 8080:80
```

Available actions include `namespaces`, `nodes`, `pods`, `deployments`, `events`,
`describe POD`, `logs POD`, `previous POD`, `follow POD`, `health`, `metrics`,
`metrics pods` and `forward POD LOCAL:REMOTE`. Logs accept a container name.

### Diagnostics

Choose **diagnose** in the picker or run

```sh
muster kube run oc demo apps diagnose
muster kube run kubectl demo apps rollout api
```

The report shows nodes, pods needing attention (including restarts),
deployment replica counts, warning events, pending CSRs and, with `oc`,
cluster operators. Pods, deployments and events use the selected namespace.
Each section shows up to 50 matching rows, failures first, and says how many
were left out. Preview the exact queries with
`muster kube plan oc demo apps diagnose`. An unavailable query marks the
report incomplete and the CLI exits unsuccessfully. Inspect each section
even when every query succeeds. For individual checks use `warnings`,
`csrs`, `operators` (oc only) or `rollout NAME` for one deployment snapshot.

### Incident workspace

Open the first checks and the SSH hosts you need together. Run this from a
terminal outside Muster.

```sh
muster -s lab incident oc demo apps demo-lab/master-0 demo-lab/worker-0
muster -s lab
```

The preview shows the context, namespace, route, exact commands, SSH
destinations and any production marks. Nothing starts until you answer `y`. If
the inventory changes while you read, nothing starts and you preview again.

The workspace shows node health for the whole cluster and warning events for
the namespace. Each is read once, and a normal shell follows below it. The hosts
you named, up to 16, open in a second tab. Use `muster kube pick` for pod logs.
Add `--via CLUSTER/HOST` to run the client on an inventory host and
`--kubeconfig` with a full path to choose a file.

A context name does not prove which cluster it reaches, so check it first.
After a restart the checks come back as plain shells and SSH stays disconnected.

### Foreground jobs

```sh
muster kube run kubectl demo apps follow api-0 app
muster kube run kubectl demo apps forward api-0 18080:80
```

**Ctrl+C stops the foreground job. Detaching keeps the pane and job alive.**
Run a forward in its own local pane. The external client binds only to
`127.0.0.1` on your workstation. Other local processes can reach that port.
Forwarding requires an interactive terminal and rejects `--via`. The client
replaces this CLI process, with no background manager or automatic restart.
Outside Muster its output is suppressed, so the launch notice alone does
not confirm a successful bind. Log following accepts lines up to 64 KiB.

### Monitoring

Pipe standard single-namespace tables without headers into the local monitor.
The cluster argument selects inventory labels. Check that the input comes
from that cluster. A match uses the first DNS label of each node.

```sh
muster kube run kubectl demo default health | muster monitor demo-lab nodes
muster kube run oc demo default metrics --no-headers | muster monitor demo-lab metrics
kubectl --context=demo -n default get pods -w --no-headers | muster monitor demo-lab pods --alert
```

The monitor also accepts `deployments`. It flags nodes without Ready status,
incomplete replicas, unhealthy pods and node CPU or memory use at 90% or more.
It exits unsuccessfully on invalid input, no data, or any warning observation.
Use shell `pipefail` to catch upstream errors. Stop a watch with Ctrl+C.

Set `ssh_alerts = true` for background SSH exits and `completion_alerts = true`
for monitor warnings with `--alert`. Both settings go above any config table.
Monitor alerts use the existing generic completion signal in hidden panes.

## Git and releases

### Prepare the release commit

Start with a clean working tree. Set the example version to the intended release and run these commands from the repository root in one Bash session.

```sh
version=0.16.0
tag="v$version"
git status --short --branch
git switch main
git pull --ff-only origin main
git fetch origin --tags
previous=$(gh release view --json tagName --jq .tagName)
git log --oneline "$previous"..HEAD
gh release view "$previous" --json name,body --jq '.name, .body'
git switch -c "release/$tag"
```

Update the workspace and internal dependency versions in Cargo.toml, refresh Cargo.lock with `cargo check --workspace`, and update the README download link and guide installation examples. Review the diff for unrelated dependency changes.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked 8</dev/null
git add Cargo.toml Cargo.lock README.md GUIDE.md
git diff --cached --check
git diff --cached
```

Commit with a short summary such as `release: prepare Muster vX.Y.Z with <feature>`. Push with `git push -u origin HEAD` and open a pull request with `gh pr create --base main --fill`. After merge, switch back to main, pull with `git pull --ff-only origin main` and check `git log -1`. Confirm CI passed for that exact commit and `git status --porcelain` is empty.

### Build and verify the assets

CI checks the code. Publishing is manual. On Linux amd64, build from the reviewed commit and keep the notes outside the upload directory.

```sh
work=$(mktemp -d)
out="$work/assets"
deb="muster_${version}-1_amd64.deb"
cargo fetch --locked
python3 dist/verify-release.py "$out"
"$out/muster-linux-x86_64" --version
cat "$out/provenance.json"
```

Check that the two build hashes match, the commit matches `git rev-parse HEAD` and `dirty` is false. The script creates the executable, archive, SBOM, provenance and manifest. Package the verified executable separately as `/usr/bin/muster` in the unsigned Debian package. Place it at `$out/$deb`. Check the package version, architecture and contents before extending the unsigned manifest.

```sh
dpkg-deb -f "$out/$deb" Version Architecture
dpkg-deb -x "$out/$deb" "$work/unpacked"
cmp "$out/muster-linux-x86_64" "$work/unpacked/usr/bin/muster"
(
  cd "$out" &&
  sha256sum "$deb" > "$deb.sha256" &&
  cat "$deb.sha256" >> SHA256SUMS &&
  sha256sum -c SHA256SUMS
)
```

### Write and publish the GitHub release

Use [v0.14.0](https://github.com/Rusty-Gopher/muster/releases/tag/v0.14.0) as the layout reference. Save the Markdown in `$work/notes.md`. Review it alongside the previous release.

1. Title the release **Muster vX.Y.Z — short feature summary**. Start the body with a level-two feature heading, a concrete first action and short bullets for shortcuts, changed defaults and compatibility.
2. Link the tour and guide using the new tag in both GitHub URLs.
3. Use the exact heading `## Upgrade on Ubuntu 24.04+ or Debian 13+ (amd64)`. Link the unsigned package directly under `releases/download/$tag/$deb` with both variables expanded.
4. Include a fenced shell block that enters Downloads, checks the literal line from `$out/$deb.sha256` with `sha256sum -c -`, installs with `sudo apt install ./PACKAGE` and runs `/usr/bin/muster --version`. Chain commands with `&&`. Replace every placeholder and test the block in a clean environment.
5. Give the expected version, explain that existing sessions keep their servers and show a fresh session name. Finish with the portable archive contents and SHA256SUMS coverage.

After all checks pass, tag only the reviewed commit. Stop if the tag already exists. Replace the summary before creating the draft.

```sh
summary='Short feature summary'
git tag "$tag" HEAD &&
git push origin "refs/tags/$tag" &&
gh release create "$tag" "$out"/* --verify-tag --draft \
  --title "Muster $tag — $summary" --notes-file "$work/notes.md"
gh release view "$tag" --web
```

Review the rendered draft, links, filenames and checksum. Publish with `gh release edit "$tag" --draft=false`. Download the published assets with `gh release download "$tag" -D "$work/download"` and run `(cd "$work/download" && sha256sum -c SHA256SUMS && sha256sum -c "$deb.sha256")`. Check the direct package link and version output. For a notes-only correction, use `gh release edit "$tag" --notes-file "$work/notes.md"` and verify the published text. Keep the tag and assets unchanged.
