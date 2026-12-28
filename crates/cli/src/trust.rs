//! Interactive OpenSSH maintenance. Never inspect terminal output to authorize a change.
use muster_server::{
    config::read_own,
    inventory::{self, Machine},
};
use std::{
    fs,
    io::{self, IsTerminal, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

fn prompt(label: &str) -> Result<String, String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("interactive terminal required".into());
    }
    print!("{label} ");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    Ok(line.trim().into())
}

pub fn menu(id: &str) -> Result<String, String> {
    if !inventory::qualified(id) && !muster_proto::valid_name(id) {
        return Err("invalid inventory target".into());
    }
    let action = match prompt(&format!(
        "{id} · [h] SSH health   [k] Review host keys   Enter cancels"
    ))?
    .as_str()
    {
        "h" => "health",
        "k" => "keys",
        _ => return Ok(String::new()),
    };
    if let Err(e) = fleet(action, id) {
        println!("{e}")
    }
    prompt("Enter to close")?;
    Ok(String::new())
}

// Only wrap direct inventory connections using system OpenSSH. A failed
// connection is an invitation to review, never proof that the key changed.
pub fn connect(id: &str, argv: &[&str]) -> Result<String, String> {
    let machine = inventory::load()?
        .remove(id)
        .ok_or("inventory changed, reload it")?;
    let expected = machine.command(&None).ok_or("missing ssh")?;
    if argv != expected || !direct(&machine) {
        return Err("inventory changed, reload it".into());
    }
    let status = Command::new(argv[0])
        .args(&argv[1..])
        .status()
        .map_err(|e| e.to_string())?;
    if status.code() == Some(255)
        && prompt("SSH failed. Type review to check for a changed host key:")? == "review"
        && review(&machine)?
    {
        return Err(Command::new(argv[0])
            .args([
                "-oStrictHostKeyChecking=yes",
                "-oUpdateHostKeys=no",
                "-S",
                "none",
            ])
            .args(&argv[1..])
            .exec()
            .to_string());
    }
    Ok(String::new())
}

pub fn fleet(action: &str, id: &str) -> Result<String, String> {
    let hosts = inventory::load()?;
    let mut count = 0;
    let mut failed = 0;
    for (name, m) in hosts
        .iter()
        .filter(|(name, m)| name.as_str() == id || m.cluster == id)
    {
        count += 1;
        println!("{name} · {} · {}", m.address, m.environment);
        if action == "health" {
            let start = Instant::now();
            let (ok, label) = health(m)?;
            println!("  {label}  {} ms", start.elapsed().as_millis());
            failed += usize::from(!ok);
        } else if let Err(e) = review(m) {
            println!("  {e}");
            failed += 1;
        }
    }
    if count == 0 {
        return Err("unknown inventory target".into());
    }
    if failed > 0 {
        return Err(format!("{failed} of {count} checks failed"));
    }
    Ok(String::new())
}

fn health(m: &Machine) -> Result<(bool, &'static str), String> {
    let cmd = m.command(&None).ok_or("missing ssh")?;
    let mut child = Command::new("/usr/bin/timeout")
        .args([
            "-k",
            "1",
            "8",
            &cmd[0],
            "-T",
            "-S",
            "none",
            "-oBatchMode=yes",
            "-oConnectTimeout=5",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-oForwardAgent=no",
            "-oClearAllForwardings=yes",
            "-oPermitLocalCommand=no",
        ])
        .args(&cmd[1..])
        .arg("true")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    child
        .stderr
        .take()
        .ok_or("missing SSH diagnostics")?
        .take(16384)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    Ok((
        status.success(),
        classify(status.success(), &String::from_utf8_lossy(&bytes)),
    ))
}

fn classify(ok: bool, msg: &str) -> &'static str {
    if ok {
        "Connected"
    } else if msg.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        "Host key changed"
    } else if msg.contains("Host key verification failed") {
        "Untrusted host key"
    } else if msg.contains("Permission denied") {
        "Authentication failed"
    } else {
        "SSH unavailable or command failed"
    }
}

fn direct(m: &Machine) -> bool {
    m.jump.is_empty() && m.address.parse::<std::net::IpAddr>().is_ok()
}

fn fingerprint(kind: &str, blob: &str) -> Result<String, String> {
    if !matches!(
        kind,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
    ) || blob.len() > 8192
        || (kind == "ssh-ed25519" && blob.len() != 68)
        || !blob
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c))
    {
        return Err("unsupported host key".into());
    }
    let mut child = Command::new("/usr/bin/ssh-keygen")
        .args(["-E", "sha256", "-lf", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    writeln!(
        child.stdin.take().ok_or("missing key input")?,
        "{kind} {blob}"
    )
    .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .nth(1)
        .filter(|s| output.status.success() && s.starts_with("SHA256:"))
        .map(str::to_owned)
        .ok_or("invalid host key".into())
}

fn review(m: &Machine) -> Result<bool, String> {
    if !direct(m) {
        return Err("key review requires a direct inventory IP without a jump host".into());
    }
    let path = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("missing home")?
        .join(".ssh/known_hosts");
    let cmd = m.command(&None).ok_or("missing ssh")?;
    let cfg = Command::new("/usr/bin/timeout")
        .args(["5", &cmd[0], "-G", "-T"])
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let settings = String::from_utf8_lossy(&cfg.stdout);
    let get = |key: &str| settings.lines().find_map(|s| s.strip_prefix(key));
    let port = m.port.unwrap_or(22);
    if !cfg.status.success()
        || get("hostname ") != Some(&m.address)
        || get("port ") != Some(port.to_string().as_str())
        || ["hostkeyalias ", "proxycommand ", "proxyjump "]
            .iter()
            .any(|key| get(key).is_some())
        || get("userknownhostsfile ").and_then(|s| s.split_whitespace().next()) != path.to_str()
    {
        return Err("custom SSH routing or trust file, review manually".into());
    }
    let host = if port == 22 {
        m.address.clone()
    } else {
        format!("[{}]:{port}", m.address)
    };
    let original = read_hosts(&path)?;
    // -F resolves hashed entries without revealing or rewriting other hosts.
    let found = Command::new("/usr/bin/ssh-keygen")
        .args(["-F", &host, "-f"])
        .arg(&path)
        .output()
        .map_err(|e| e.to_string())?;
    let matches = String::from_utf8_lossy(&found.stdout);
    if !found.status.success() {
        return Err("no existing key, use normal SSH enrollment".into());
    }
    let rows = matches
        .lines()
        .filter(|s| !s.starts_with('#'))
        .collect::<Vec<_>>();
    if rows.is_empty() || rows.len() > 8 {
        return Err("unexpected number of existing keys".into());
    }
    let mut previous = Vec::new();
    for row in &rows {
        let mut fields = row.split_whitespace();
        let name = fields.next().ok_or("missing host")?;
        if name != host && (!name.starts_with("|1|") || name.contains(',')) {
            return Err("shared or marked key, review manually".into());
        }
        let kind = fields.next().ok_or("missing algorithm")?;
        let blob = fields.next().ok_or("missing key")?;
        previous.push((kind, fingerprint(kind, blob)?));
    }
    let scan = Command::new("/usr/bin/timeout")
        .args([
            "7",
            "/usr/bin/ssh-keyscan",
            "-T",
            "5",
            "-t",
            "ed25519",
            "-p",
            &port.to_string(),
            &m.address,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let data = String::from_utf8_lossy(&scan.stdout);
    let words = data.split_whitespace().collect::<Vec<_>>();
    if !scan.status.success() || words.len() != 3 || words[0] != host || words[1] != "ssh-ed25519" {
        return Err("no unambiguous Ed25519 response".into());
    }
    let next = fingerprint("ssh-ed25519", words[2])?;
    if previous.iter().any(|(_, fp)| fp == &next) {
        println!("  Unchanged {next}");
        return Ok(false);
    }
    println!("Review · {host} · replace all {} matching keys", rows.len());
    for (kind, fp) in previous {
        println!("Old {kind} {fp}")
    }
    println!("New ssh-ed25519 {next}");
    if prompt(
        "Enter the full SHA256 fingerprint from a trusted independent source to replace this key, or Enter to skip:",
    )? != next
    {
        return Err("key unchanged".into());
    }
    let updated = rotate(&original, &rows, words[2])?;
    let backup = save(&path, &original, &updated)?;
    println!("Updated {host}. Backup {}", backup.display());
    Ok(true)
}

// Preserve the first (possibly hashed) host label and all unrelated bytes.
fn rotate(text: &str, rows: &[&str], blob: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut remaining = rows.to_vec();
    for row in text.split_inclusive('\n') {
        let line = row.trim_end_matches(['\r', '\n']);
        if rows.contains(&line) {
            let at = remaining
                .iter()
                .position(|v| *v == line)
                .ok_or("ambiguous key")?;
            if remaining.len() == rows.len() {
                let name = line.split_whitespace().next().ok_or("missing host")?;
                out.push_str(&format!("{name} ssh-ed25519 {blob}{}", &row[line.len()..]));
            }
            remaining.remove(at);
        } else {
            out.push_str(row)
        }
    }
    if rows.is_empty() || !remaining.is_empty() {
        return Err("stale key".into());
    }
    Ok(out)
}

fn read_hosts(path: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err("expected a regular known_hosts file without links".into());
    }
    read_own(path, rustix::process::getuid().as_raw())
}

fn save(path: &Path, original: &str, updated: &str) -> Result<PathBuf, String> {
    let dir = path.parent().ok_or("missing directory")?;
    let meta = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::getuid().as_raw()
        || meta.mode() & 0o022 != 0
    {
        return Err("unsafe SSH directory".into());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let backup = dir.join(format!("known_hosts.muster-{stamp}.bak"));
    let tmp = dir.join(".known_hosts.muster-new");
    let create = |p: &Path| {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(p)
            .map_err(|e| e.to_string())
    };
    let mut file = create(&tmp)?;
    let result = (|| {
        file.write_all(updated.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        let mut copy = create(&backup)?;
        copy.write_all(original.as_bytes())
            .and_then(|_| copy.sync_all())
            .map_err(|e| e.to_string())?;
        if read_hosts(path)? != original {
            return Err("known_hosts changed during review".into());
        }
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(backup)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_rotation_only() {
        let text = "# comment\n|1|hash ssh-ed25519 old\nother unchanged\nhost ssh-rsa another\n";
        let rows = ["|1|hash ssh-ed25519 old", "host ssh-rsa another"];
        assert_eq!(
            rotate(text, &rows, "new").unwrap(),
            "# comment\n|1|hash ssh-ed25519 new\nother unchanged\n"
        );
        assert!(rotate("unrelated", &rows, "new").is_err());
        assert!(rotate("old\nold\n", &["old"], "new").is_err());
        assert!(fingerprint("ssh-ed25519", "invalid").is_err());
        assert_eq!(
            classify(false, "Permission denied"),
            "Authentication failed"
        );
        assert_eq!(
            classify(false, "REMOTE HOST IDENTIFICATION HAS CHANGED"),
            "Host key changed"
        );
    }
    #[test]
    fn backup_and_stale_review() {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::env::temp_dir().join(format!("muster-keys-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("known_hosts");
        fs::write(&path, "old").unwrap();
        let backup = save(&path, "old", "new").unwrap();
        assert_eq!(read_hosts(&backup).unwrap(), "old");
        assert_eq!(fs::metadata(&backup).unwrap().mode() & 0o777, 0o600);
        assert!(save(&path, "old", "stale").is_err());
        assert_eq!(read_hosts(&path).unwrap(), "new");
        let key = dir.join("fixture");
        assert!(
            Command::new("/usr/bin/ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(&key)
                .status()
                .unwrap()
                .success()
        );
        let public = fs::read_to_string(key.with_extension("pub")).unwrap();
        assert!(
            fingerprint("ssh-ed25519", public.split_whitespace().nth(1).unwrap())
                .unwrap()
                .starts_with("SHA256:")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
