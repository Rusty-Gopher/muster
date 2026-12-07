//! Hands text to the desktop clipboard through a helper program (FR-7).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DIRS: &[&str] = &["/usr/bin", "/bin", "/usr/local/bin"];
const PASSED: &[&str] = &["WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY"];
const LIMIT: Duration = Duration::from_secs(3);

fn find(name: &str) -> Option<String> {
    DIRS.iter()
        .map(|d| format!("{d}/{name}"))
        .find(|p| Path::new(p).is_file())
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

/// Runs the helper on its own thread and kills it if it hangs, so the interface never waits.
pub fn copy(command: Vec<String>, env: Vec<(String, String)>, text: String) {
    std::thread::spawn(move || {
        let Some((program, args)) = command.split_first() else {
            return;
        };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in env.iter().filter(|(k, _)| PASSED.contains(&k.as_str())) {
            cmd.env(k, v);
        }
        let Ok(mut child) = cmd.spawn() else {
            eprintln!("muster: clipboard helper did not start");
            return;
        };
        let stdin = child.stdin.take();
        let writer = std::thread::spawn(move || {
            if let Some(mut pipe) = stdin {
                let _ = pipe.write_all(text.as_bytes());
            }
        });
        let deadline = Instant::now() + LIMIT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if Instant::now() >= deadline => {
                    eprintln!("muster: clipboard helper timed out");
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let _ = writer.join();
    });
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
}
