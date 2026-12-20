# muster

A multi-tab terminal for Linux. Run shells and agents side by side, split panes,
and reconnect from another device. Agents can exchange messages through their own tools.

![Switching tabs, splitting panes and reconnecting to a sample session](assets/demo.gif)

## Run

[Download the Linux x86_64 release](https://github.com/Rusty-Gopher/muster/releases)
or install from the repository with `cargo install --locked --path crates/cli`.

Run `muster`. Press `Ctrl+B ?` for shortcuts or `Ctrl+B q` to detach.

## Safe by design

No telemetry or network listener. Muster redraws terminal output and gives
agents no API to control other tabs. They still share your Linux account.

## From your phone

In Termux or another SSH client, run `ssh -t user@host muster`.
You take over the session from your desktop. Detach to keep it running.
