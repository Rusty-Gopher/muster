# muster

A terminal multiplexer for running Claude Code, for Linux. See
`docs/REQUIREMENTS.md` for what it promises and what it does not.

State: milestone M1. One pane, detach and reattach. No tabs or splits yet.

## Build and run

```
cargo build --release
./target/release/muster
```

- `ctrl+b q` detaches; the shell and whatever runs in it keep going.
- `muster` again reattaches.
- `ctrl+b ctrl+b` sends a real `ctrl+b`.
- `exit` in the shell closes the pane and stops the server.
- `muster kill-server` stops everything.

The server log is `$XDG_RUNTIME_DIR/muster/server.log`. It never contains pane
content or keystrokes.

## Checks

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
cargo audit
```
