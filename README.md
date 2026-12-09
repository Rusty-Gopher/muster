# muster

A terminal for running AI agents, built for Linux.

Open a tab for each agent: Claude Code, Codex, a plain shell, an SSH session
to a server. Group tabs into workspaces. See at a glance which agent is
working, which is done, and which is waiting for you. Walk away, come back
later, even from your phone, and everything is still running.

## What you get

- **Workspaces and tabs**, listed in a sidebar. Click to switch, double-click
  to rename.
- **Agent status.** `●` working, `!` waiting for you, `✓` done.
  `ctrl+b o` jumps to the one that needs you.
- **SSH hosts** from your `~/.ssh/config`, one keypress away. Production
  hosts show in red.
- **Sessions that keep running.** Close the window, reattach later. After a
  reboot your workspaces and tabs come back.
- **Phone access** over SSH, no app needed.

## Agents working together

An agent in one tab can call another itself. Claude Code can run
`codex exec "review this change"` and read the answer, and you watch both in
muster.

What muster will not do is let one tab read or type into another. That wall
is on purpose: an agent that gets confused, or tricked by something it read,
cannot take over your other sessions.

## Start

On Ubuntu or Debian:

```
sudo apt install git build-essential rustup
git clone <repository URL> muster
cd muster
make install          # builds and installs into ~/.local, no root
source ~/.profile     # only if `muster` is not found yet
muster
```

The first build downloads the pinned Rust version and takes a few minutes.
Inside muster, `ctrl+b ?` shows the keys and `ctrl+b q` detaches.

For agent status marks, run this once and restart Claude Code:

```
muster setup claude
```

Check the install with `muster doctor`.

## From your phone

muster runs on your Linux machine. On Android, install Termux, SSH into the
machine and run `muster`. You get the same tabs and the same agents. The
layout fits a narrow screen by itself. Steps are in
[docs/GUIDE.md](docs/GUIDE.md#from-your-phone).

## Safe by design

- **No internet.** muster never connects anywhere: no update checks, no
  telemetry. The only network traffic is what you run yourself, like `ssh`
  and `git`.
- **Tabs are walled off** from each other.
- **Output is cleaned.** What a program prints is redrawn by muster, never
  passed straight to your terminal.
- **Small and memory-safe.** Rust with no `unsafe` code and few dependencies.

It is not a sandbox. An agent can still do anything your user account can.
[docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) says exactly what is and is not
covered.

## More

- [docs/GUIDE.md](docs/GUIDE.md): keys, mouse, config, SSH, upgrade.
- [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md): what muster promises.

Linux only. Version 0.1, early.
