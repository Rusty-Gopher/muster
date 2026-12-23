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

fn paths(raw: &str) -> impl Iterator<Item = &str> {
    raw.split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter(|s| s.starts_with('/') && !s.contains(char::is_control) && !s.contains('\u{fffd}'))
}
pub fn worktrees(open: Option<&str>) -> Result<String, String> {
    use std::os::unix::process::CommandExt;
    let raw = git(&["worktree", "list", "--porcelain", "-z"])?;
    if let Some(path) = open {
        let path = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
        if !paths(&raw).any(|p| path == std::path::Path::new(p)) {
            return Err("Choose a registered worktree root".into());
        }
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| s.starts_with('/'))
            .unwrap_or_else(|| "/bin/sh".into());
        return Err(Command::new(shell).current_dir(path).exec().to_string());
    }
    Ok(paths(&raw).collect::<Vec<_>>().join("\n"))
}

#[test]
fn ns_07_paths() {
    assert_eq!(
        paths("worktree /a b\0HEAD foo\0\0worktree /bad\nname\0worktree ../bad\0")
            .collect::<Vec<_>>(),
        ["/a b"]
    );
}

pub fn create(branch: &str, path: &str) -> Result<String, String> {
    if branch.starts_with('-')
        || branch.contains(char::is_control)
        || path.is_empty()
        || path.contains(char::is_control)
        || std::fs::symlink_metadata(path).is_ok()
    {
        return Err("Choose a new branch and an unused destination".into());
    }
    let status = Command::new("/usr/bin/git")
        .args([
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "worktree",
            "add",
            "-b",
            branch,
            "--",
            path,
            "HEAD",
        ])
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(
            "Git could not create the worktree. Check branch and destination before retrying."
                .into(),
        );
    }
    Ok(format!("Created {path} on {branch}"))
}

#[test]
fn ns_07_refuse_existing_paths_and_options() {
    assert!(create("main", ".").is_err());
    assert!(create("--force", "missing").is_err());
}

pub fn review(staged: bool) -> Result<String, String> {
    let mut args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--ignore-submodules=all",
    ];
    if staged {
        args.push("--cached");
    }
    args.push("--");
    let diff = git(&args)?;
    Ok(if diff.is_empty() {
        "No tracked changes in this view.".into()
    } else {
        display(&diff)
    })
}

#[test]
fn ns_08_diff_drops_escape_sequences() {
    assert_eq!(
        display("+\x1b]52;c;evil\x07\n-\r\u{9b}test"),
        "+]52;c;evil\n-test"
    );
}

pub fn pick() -> Result<String, String> {
    let list = worktrees(None)?;
    let rows: Vec<_> = list.lines().collect();
    if let Some(i) = muster_client::view::browse(&rows, false)? {
        // Re-read the registry after dismissal. Never execute a displayed string.
        return worktrees(Some(rows[i]));
    }
    Ok(String::new())
}

pub fn view(staged: bool) -> Result<String, String> {
    let text = review(staged)?;
    muster_client::view::browse(&text.lines().collect::<Vec<_>>(), true)?;
    Ok(String::new())
}
