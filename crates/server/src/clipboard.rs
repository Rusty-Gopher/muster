//! Hands text to the desktop clipboard through a helper program (FR-7).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const DIRS: &[&str] = &["/usr/bin", "/bin", "/usr/local/bin"];
const PASSED: &[&str] = &["WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY"];
const LIMIT: Duration = Duration::from_secs(3);
const MAX_STUCK_WRITERS: usize = 4;

fn find(name: &str) -> Option<String> {
    DIRS.iter()
        .map(|d| format!("{d}/{name}"))
        .find(|p| Path::new(p).is_file())
}

/// The program that opens a web link: the user's own command, or `xdg-open` from a fixed system directory.
pub fn opener(configured: &Option<Vec<String>>) -> Option<Vec<String>> {
    configured
        .clone()
        .or_else(|| find("xdg-open").map(|p| vec![p]))
}

/// Starts the opener with the link as its last argument. Nothing is passed through a shell.
pub fn open(mut command: Vec<String>, env: &[(String, String)], url: String) -> bool {
    if command.is_empty() || !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    let program = command.remove(0);
    let mut cmd = Command::new(program);
    cmd.args(command)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in env.iter().filter(|(k, _)| PASSED.contains(&k.as_str())) {
        cmd.env(k, v);
    }
    cmd.spawn().is_ok()
}

/// Picks the helper: the user's own command, or a known tool from a fixed system directory.
pub fn helper(configured: &Option<Vec<String>>, env: &[(String, String)]) -> Option<Vec<String>> {
    if let Some(c) = configured {
        return Some(c.clone());
    }
    let has = |k: &str| env.iter().any(|(n, v)| n == k && !v.is_empty());
    if has("WAYLAND_DISPLAY")
        && let Some(p) = find("wl-copy")
    {
        return Some(vec![p]);
    }
    if !has("DISPLAY") {
        return None;
    }
    if let Some(p) = find("xclip") {
        return Some(vec![p, "-selection".into(), "clipboard".into()]);
    }
    find("xsel").map(|p| vec![p, "--clipboard".into(), "--input".into()])
}

pub struct Job {
    pub command: Vec<String>,
    pub env: Vec<(String, String)>,
    pub text: String,
}

/// One worker runs one helper at a time. A newer request replaces a waiting one,
/// so a pane that floods clipboard writes cannot pile up processes or threads.
#[derive(Default)]
pub struct Clipboard {
    slot: Mutex<Option<Job>>,
    wake: Condvar,
    writers: AtomicUsize,
}

impl Clipboard {
    pub fn start() -> Arc<Clipboard> {
        let c = Arc::new(Clipboard::default());
        let worker = c.clone();
        std::thread::spawn(move || {
            loop {
                let job = {
                    let mut slot = worker.slot.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        match slot.take() {
                            Some(job) => break job,
                            None => {
                                slot = worker.wake.wait(slot).unwrap_or_else(|e| e.into_inner())
                            }
                        }
                    }
                };
                worker.run(job);
            }
        });
        c
    }

    pub fn submit(&self, job: Job) {
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(job);
        self.wake.notify_one();
    }

    fn run(self: &Arc<Self>, job: Job) {
        let Some((program, args)) = job.command.split_first() else {
            return;
        };
        if self.writers.load(Ordering::SeqCst) >= MAX_STUCK_WRITERS {
            eprintln!("muster: clipboard helper skipped: earlier helpers still hold their input");
            return;
        }
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in job.env.iter().filter(|(k, _)| PASSED.contains(&k.as_str())) {
            cmd.env(k, v);
        }
        let Ok(mut child) = cmd.spawn() else {
            eprintln!("muster: clipboard helper did not start");
            return;
        };
        // Not joined: a helper that never reads must not hold up the worker.
        if let Some(mut pipe) = child.stdin.take() {
            let (me, text) = (self.clone(), job.text);
            self.writers.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
                drop(pipe);
                me.writers.fetch_sub(1, Ordering::SeqCst);
            });
        }
        // The server's reaper may collect the helper first; a wait error then also means it has ended.
        let deadline = Instant::now() + LIMIT;
        while let Ok(None) = child.try_wait() {
            if Instant::now() >= deadline {
                eprintln!("muster: clipboard helper timed out");
                if let Ok(None) = child.try_wait() {
                    let _ = child.kill();
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sr_21_helper_is_the_config_command_or_a_system_tool_never_from_path() {
        let env = vec![
            ("WAYLAND_DISPLAY".to_string(), "wayland-0".to_string()),
            ("PATH".to_string(), "/tmp/evil".to_string()),
        ];
        assert_eq!(
            helper(&Some(vec!["/opt/copy".into()]), &env),
            Some(vec!["/opt/copy".to_string()])
        );
        if let Some(found) = helper(&None, &env) {
            assert!(DIRS.iter().any(|d| found[0].starts_with(d)), "{found:?}");
        }
        assert_eq!(helper(&None, &[]), None);
        assert_eq!(helper(&None, &[("DISPLAY".into(), String::new())]), None);
    }

    #[test]
    fn sr_08_a_flood_of_copies_runs_few_helpers_and_keeps_the_last() {
        let file = std::env::temp_dir().join(format!("muster-clip-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let c = Clipboard::start();
        let command = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("cat >> '{}'", file.display()),
        ];
        for i in 0..500 {
            c.submit(Job {
                command: command.clone(),
                env: Vec::new(),
                text: format!("{i}\n"),
            });
        }
        let start = Instant::now();
        let lines = loop {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            if text.ends_with("499\n") {
                break text.lines().count();
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{text:?}");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(lines < 250, "{lines} helpers ran");
        std::fs::remove_file(&file).unwrap();
    }
}
