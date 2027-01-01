use super::probe::{candidate, fingerprint, review_config, route_matches};
use super::prompt;
use muster_server::{config::read_own, inventory::Machine};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) struct TrustFile {
    pub(super) path: PathBuf,
    original: String,
}

impl TrustFile {
    pub(super) fn load() -> Result<Self, String> {
        let path = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("missing home")?
            .join(".ssh/known_hosts");
        Ok(Self {
            original: read_hosts(&path)?,
            path,
        })
    }

    pub(super) fn apply(&self, changes: &[Change]) -> Result<(), String> {
        let mut updated = self.original.clone();
        let mut seen = std::collections::BTreeSet::new();
        for change in changes {
            let rows: Vec<_> = change.rows.iter().map(String::as_str).collect();
            if rows.iter().any(|row| !seen.insert(*row)) {
                return Err("overlapping host entries, review hosts separately".into());
            }
            updated = rotate(&updated, &rows, &change.blob)?;
        }
        let backup = save(&self.path, &self.original, &updated)?;
        println!("Saved new host keys. Backup {}", backup.display());
        Ok(())
    }
}

pub(super) enum Scan {
    Unchanged(String),
    Changed(Change),
}

pub(super) struct Change {
    host: String,
    previous: Vec<(String, String)>,
    next: String,
    rows: Vec<String>,
    blob: String,
}

impl Change {
    pub(super) fn had_ed25519(&self) -> bool {
        self.previous.iter().any(|(kind, _)| kind == "ssh-ed25519")
    }

    pub(super) fn show(&self) {
        println!(
            "  {} · saved keys to replace: {}",
            self.host,
            self.rows.len()
        );
        for (kind, fp) in &self.previous {
            println!("  Old {kind} {fp}");
        }
        println!("  New ssh-ed25519 {}", self.next);
    }
}

pub(super) fn confirm(changes: &[Change], connect: bool) -> Result<bool, String> {
    println!("Compare every new fingerprint with a trusted source such as the server console.");
    let (answer, fingerprint) = if let [change] = changes {
        let action = if connect {
            "replace & connect"
        } else {
            "replace"
        };
        (
            prompt(&format!(
                "R + Enter to {action} ({} saved keys) or paste trusted SHA256 · Enter cancels",
                change.rows.len()
            ))?,
            Some(change.next.as_str()),
        )
    } else {
        (
            prompt(&format!(
                "R + Enter to replace all saved keys for {} changed destinations · Enter cancels",
                changes.len()
            ))?,
            None,
        )
    };
    Ok(approved(&answer, fingerprint))
}

pub(super) fn scan(m: &Machine, path: &Path) -> Result<Scan, String> {
    let mut cmd = m.command(&None).ok_or("missing ssh")?;
    let _config = review_config(&mut cmd)?;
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
        || !route_matches(m, &settings)
        || get("userknownhostsfile ").and_then(|s| s.split_whitespace().next()) != path.to_str()
    {
        return Err("custom SSH routing or trust file, review manually".into());
    }
    let host = if port == 22 {
        m.address.clone()
    } else {
        format!("[{}]:{port}", m.address)
    };
    // -F resolves hashed entries without revealing or rewriting other hosts.
    let found = Command::new("/usr/bin/ssh-keygen")
        .args(["-F", &host, "-f"])
        .arg(path)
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
    let blob = candidate(&cmd)?;
    let next = fingerprint("ssh-ed25519", &blob)?;
    if previous.iter().any(|(_, fp)| fp == &next) {
        return Ok(Scan::Unchanged(next));
    }
    Ok(Scan::Changed(Change {
        host,
        next,
        blob,
        previous: previous
            .into_iter()
            .map(|(kind, fp)| (kind.to_owned(), fp))
            .collect(),
        rows: rows.into_iter().map(str::to_owned).collect(),
    }))
}

fn approved(answer: &str, fingerprint: Option<&str>) -> bool {
    answer.eq_ignore_ascii_case("r")
        || fingerprint.is_some_and(|fp| {
            answer == "verified" || (answer.starts_with("SHA256:") && answer == fp)
        })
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
    let tmp = dir.join(format!(".known_hosts.muster-{stamp}"));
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
    fn explicit_key_approval() {
        let next = "SHA256:example";
        for answer in ["r", "R"] {
            assert!(approved(answer, Some(next)));
            assert!(approved(answer, None));
        }
        for answer in ["", "yes", "verified", next] {
            assert!(!approved(answer, None));
        }
        assert!(approved("verified", Some(next)));
        assert!(approved(next, Some(next)));
        for answer in ["", "yes", "review", "SHA256:exam", "SHA256:wrong"] {
            assert!(!approved(answer, Some(next)));
        }
    }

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
    }
    #[test]
    fn fleet_rotation_is_one_write_or_none() {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::env::temp_dir().join(format!("muster-batch-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("known_hosts");
        let original = "a ssh-rsa old\n# untouched\nb ssh-ed25519 old\n".to_string();
        fs::write(&path, &original).unwrap();
        let file = TrustFile { path, original };
        let change = |host: &str, kind: &str| Change {
            host: host.into(),
            rows: vec![format!("{host} {kind} old")],
            previous: vec![],
            next: String::new(),
            blob: format!("new-{host}"),
        };
        for other in ["a", "missing"] {
            assert!(
                file.apply(&[change("a", "ssh-rsa"), change(other, "ssh-rsa")])
                    .is_err()
            );
            assert_eq!(read_hosts(&file.path).unwrap(), file.original);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
        file.apply(&[change("a", "ssh-rsa"), change("b", "ssh-ed25519")])
            .unwrap();
        assert_eq!(
            read_hosts(&file.path).unwrap(),
            "a ssh-ed25519 new-a\n# untouched\nb ssh-ed25519 new-b\n"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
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
