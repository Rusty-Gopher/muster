//! Explicit, short-lived Git queries. Never run from a server redraw.
use std::io::Read;
use std::process::{Command, Stdio};

fn git(args: &[&str]) -> Result<String, String> {
    let mut child = Command::new("/usr/bin/timeout")
        .args([
            "-k",
            "1",
            "5",
            "/usr/bin/git",
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "color.ui=false",
        ])
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(524289)
        .read_to_end(&mut bytes);
    let status = child.wait().map_err(|e| e.to_string())?;
    result.map_err(|e| e.to_string())?;
    if bytes.len() > 524288 {
        return Err("Git output exceeds 512 KiB. Narrow the change set.".into());
    }
    if !status.success() {
        return Err("Git failed or timed out. Check the repository and Git installation.".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn display(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
fn summary(raw: &str) -> Result<String, String> {
    let mut lines = raw.lines();
    let branch = lines
        .next()
        .and_then(|l| l.strip_prefix("## "))
        .ok_or("Missing Git branch")?;
    let changes = lines.count();
    Ok(format!("{} · {changes} changed", display(branch)))
}
pub fn status() -> Result<String, String> {
    summary(&git(&[
        "status",
        "--porcelain=v1",
        "--branch",
        "--ignore-submodules=all",
    ])?)
}

#[test]
fn ns_04_status() {
    assert_eq!(
        summary("## main\n M src\n?? new\n").unwrap(),
        "main · 2 changed"
    );
    assert_eq!(
        summary("## HEAD (no branch)\n").unwrap(),
        "HEAD (no branch) · 0 changed"
    );
    assert!(summary("").is_err());
    assert!(!display("\x1b[31m\x07").contains('\x1b'));
}
