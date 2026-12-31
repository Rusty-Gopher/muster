//! `muster doctor`: prints what protects this installation and what does not (SR-27).

use muster_proto::session_socket;
use muster_server::config::Config;
use muster_server::{clipboard, ssh};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Report {
    pub lines: Vec<String>,
    pub failed: bool,
}

impl Report {
    fn ok(&mut self, text: String) {
        self.lines.push(format!("ok    {text}"));
    }
    fn warn(&mut self, text: String) {
        self.lines.push(format!("warn  {text}"));
    }
    fn fail(&mut self, text: String) {
        self.failed = true;
        self.lines.push(format!("FAIL  {text}"));
    }
    fn info(&mut self, text: String) {
        self.lines.push(format!("      {text}"));
    }

    /// Checks that a path is the user's own with exactly the given mode.
    fn private(&mut self, what: &str, path: &Path, uid: u32, mode: u32) {
        match std::fs::symlink_metadata(path) {
            Err(_) => self.info(format!("{what}: {} (not there yet)", path.display())),
            Ok(md) if md.uid() != uid => self.fail(format!(
                "{what}: {} is owned by another user",
                path.display()
            )),
            Ok(md) if md.mode() & 0o777 != mode => self.fail(format!(
                "{what}: {} has mode {:04o}, expected {mode:04o}",
                path.display(),
                md.mode() & 0o777
            )),
            Ok(_) => self.ok(format!("{what}: {} mode {mode:04o}", path.display())),
        }
    }
}

fn sysctl(path: &str) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

// The server hides /proc/<pid>/exe from us, so compare ages instead.
pub fn older_than_this_binary(sock: &Path) -> bool {
    let started = std::fs::metadata(sock).and_then(|m| m.modified());
    let installed = std::fs::metadata("/proc/self/exe").and_then(|m| m.modified());
    matches!((started, installed), (Ok(s), Ok(i)) if s < i)
}

pub fn run(session: &str) -> Report {
    let mut r = Report::default();
    let uid = rustix::process::getuid();
    if uid.is_root() {
        r.fail("running as root; muster refuses to".into());
    }
    let uid = uid.as_raw();
    r.info(format!(
        "this program: muster {} at {}",
        crate::version(),
        std::env::current_exe().map_or("unknown".into(), |p| p.display().to_string())
    ));
    let env = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let home = env("HOME");

    match env("XDG_RUNTIME_DIR") {
        None => r.fail("XDG_RUNTIME_DIR is not set; the server cannot start".into()),
        Some(runtime) => {
            let sock = session_socket(&runtime, session);
            r.private("socket directory", &runtime.join("muster"), uid, 0o700);
            r.private("socket", &sock, uid, 0o600);
            r.private("server log", &sock.with_extension("log"), uid, 0o600);
            match UnixStream::connect(&sock) {
                Ok(_) if older_than_this_binary(&sock) => r.warn(format!(
                    "server for session {session} was started before this muster was installed and still runs the old build; panes keep working, `muster kill-server` then `muster` switches"
                )),
                Ok(_) => r.ok(format!("server for session {session} is running")),
                Err(_) => r.info(format!("no server is running for session {session}")),
            }
        }
    }
    if let Some(state) =
        env("XDG_STATE_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/state")))
    {
        r.private(
            "saved layout",
            &state.join("muster").join(format!("{session}.layout.toml")),
            uid,
            0o600,
        );
    }

    let config = match Config::path() {
        None => {
            r.fail("HOME is not set; no config can be found".into());
            Config::default()
        }
        Some(path) => match Config::load(&path, uid) {
            Ok(c) if path.exists() => {
                r.ok(format!(
                    "config: {} is yours and reads without errors",
                    path.display()
                ));
                c
            }
            Ok(c) => {
                r.info(format!(
                    "config: {} does not exist; defaults are used",
                    path.display()
                ));
                c
            }
            Err(e) => {
                r.fail(format!("config is ignored: {e}"));
                Config::default()
            }
        },
    };

    let client_env: Vec<(String, String)> = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
        .collect();
    match clipboard::helper(&config.clipboard, &client_env) {
        Some(c) => r.ok(format!("clipboard: copies go through {}", c.join(" "))),
        None => r.warn("clipboard: no helper found; install wl-clipboard or xclip, or set clipboard in the config".into()),
    }
    r.info(format!(
        "clipboard: local programs may request a copy: {}. OSC 52 reads are denied. Manual ssh counts as local. Confirm with accept_clipboard within 30 seconds.",
        if config.osc52_write {
            "yes (osc52_write = true)"
        } else {
            "no"
        }
    ));
    let allowed: Vec<&str> = config
        .hosts
        .iter()
        .filter(|(_, s)| config.osc52_write && s.clipboard)
        .map(|(n, _)| n.as_str())
        .collect();
    r.info(format!(
        "clipboard: SSH hosts that may request a copy: {}",
        if allowed.is_empty() {
            "none".to_string()
        } else {
            allowed.join(", ")
        }
    ));
    match clipboard::opener(&config.opener) {
        Some(c) => r.ok(format!(
            "links: opened with {} after you confirm",
            c.join(" ")
        )),
        None => {
            r.warn("links: no opener found; install xdg-utils or set opener in the config".into())
        }
    }

    match muster_server::inventory::load_all() {
        Ok((inv, local)) if !inv.is_empty() || !local.is_empty() => r.info(format!(
            "inventory: {} machines, {} Kubernetes-only clusters",
            inv.len(),
            local.len()
        )),
        Err(_) => r.fail("invalid inventory, run muster inventory validate".into()),
        _ => r.info("No inventory yet. Use muster setup to add clusters.".into()),
    }
    match ssh::command(&config.ssh, "example") {
        Some(c) => r.ok(format!(
            "ssh: {} is started as `{} -- <host>` for aliases. Inventory can add -J and -p",
            c[0], c[0]
        )),
        None => r.warn("ssh: no ssh program found".into()),
    }
    if let Some(home) = &home {
        let hosts = ssh::hosts_in(&home.join(".ssh/config"));
        r.info(format!("ssh: {} hosts in ~/.ssh/config", hosts.len()));
        for w in ssh::forwarding_warnings(&home.join(".ssh/config")) {
            r.warn(format!("ssh: {w}"));
        }
        let hooks = std::fs::read_to_string(
            std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"))
                .join("settings.json"),
        )
        .unwrap_or_default();
        if hooks.contains("claude-status.sh") {
            r.ok("Claude Code status hooks are installed".into());
        } else {
            r.info(
                "Claude Code status hooks are not installed; `muster setup claude` adds them"
                    .into(),
            );
        }
    }

    match sysctl("/proc/sys/dev/tty/legacy_tiocsti") {
        Some(0) => r.ok(
            "kernel: a program cannot push keystrokes into another terminal (legacy_tiocsti = 0)"
                .into(),
        ),
        Some(_) => r.warn(
            "kernel: dev.tty.legacy_tiocsti is 1; a program in one pane can type into another"
                .into(),
        ),
        None => r.info("kernel: dev.tty.legacy_tiocsti not present (kernel older than 6.2)".into()),
    }
    match sysctl("/proc/sys/kernel/yama/ptrace_scope") {
        Some(n) if n >= 1 => r.ok(format!(
            "kernel: a pane program cannot attach a debugger to muster (ptrace_scope = {n})"
        )),
        Some(_) => r.warn(
            "kernel: yama ptrace_scope is 0; any of your programs can read muster's memory".into(),
        ),
        None => r.warn(
            "kernel: yama is not active; any of your programs can read muster's memory".into(),
        ),
    }
    r.info("limit: muster is not a sandbox; a program in a pane can still read your files".into());
    r
}
