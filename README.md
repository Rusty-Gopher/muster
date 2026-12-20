# muster

A multi-tab Linux terminal for running agents side by side. Claude Code can ask
Codex for a review with `codex exec "review this change"` and read the reply.

Install from the repo with `cargo install --locked --path crates/cli`, then run `muster`.
`Ctrl+B ?` shows shortcuts. `Ctrl+B q` detaches.

## Safe by design

No telemetry or network listener. Muster redraws terminal output and gives
agents no API to control other tabs. They still share your Linux account.

## From your phone

In Termux or another SSH client, run `ssh -t user@host muster`.
You take over the session from your desktop. Detach to keep it running.
