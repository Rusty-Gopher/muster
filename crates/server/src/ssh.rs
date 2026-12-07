//! Host names from the user's SSH config, and the one way muster starts `ssh` (FR-17, SR-16, SR-17).

use std::path::{Path, PathBuf};

const MAX_HOSTS: usize = 500;
const MAX_DEPTH: usize = 4;
const MAX_FILE: u64 = 1 << 20;
const DIRS: &[&str] = &["/usr/bin", "/bin", "/usr/local/bin"];

/// A host or `user@host` that is safe to hand to `ssh` as one argument (SR-16).
pub fn valid_host(host: &str) -> bool {
    let name = |s: &str| {
        !s.is_empty()
            && s.len() <= 253
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
    };
    match host.split_once('@') {
        Some((user, rest)) => name(user) && user.len() <= 32 && name(rest),
        None => name(host),
    }
}

/// The exact argument list: the program, `--`, the host. Nothing turns on forwarding or sharing (SR-17).
pub fn command(configured: &Option<String>, host: &str) -> Option<Vec<String>> {
    if !valid_host(host) {
        return None;
    }
    let program = configured.clone().or_else(|| {
        DIRS.iter()
            .map(|d| format!("{d}/ssh"))
            .find(|p| Path::new(p).is_file())
    })?;
    Some(vec![program, "--".into(), host.into()])
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, tail)) => {
            name.len() >= head.len() + tail.len()
                && name.starts_with(head)
                && name.ends_with(tail.rsplit('*').next().unwrap_or(""))
        }
    }
}

fn included(spec: &str, base: &Path) -> Vec<PathBuf> {
    let spec = spec.trim_matches('"');
    let path = match spec.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_default(),
        None if spec.starts_with('/') => PathBuf::from(spec),
        None => base.join(spec),
    };
    let (Some(dir), Some(file)) = (path.parent(), path.file_name().and_then(|f| f.to_str())) else {
        return Vec::new();
    };
    if !file.contains('*') {
        return vec![path.clone()];
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| matches(file, n)))
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

fn collect(path: &Path, base: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH
        || std::fs::metadata(path).map_or(true, |m| !m.is_file() || m.len() > MAX_FILE)
    {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        let (key, rest) = line
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or((line, ""));
        let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        if key.eq_ignore_ascii_case("host") {
            for name in rest.split_whitespace().map(|n| n.trim_matches('"')) {
                if valid_host(name)
                    && !name.contains('@')
                    && !out.iter().any(|h| h == name)
                    && out.len() < MAX_HOSTS
                {
                    out.push(name.to_string());
                }
            }
        } else if key.eq_ignore_ascii_case("include") {
            for spec in rest.split_whitespace() {
                for file in included(spec, base) {
                    collect(&file, base, depth + 1, out);
                }
            }
        }
    }
}

/// Every `Host` name without wildcards in `config` and the files it includes.
pub fn hosts_in(config: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect(
        config,
        config.parent().unwrap_or(Path::new("/")),
        0,
        &mut out,
    );
    out
}

pub fn hosts() -> Vec<String> {
    std::env::var_os("HOME")
        .map(|h| hosts_in(&PathBuf::from(h).join(".ssh").join("config")))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sr_16_host_names_that_could_be_options_or_shell_text_are_refused() {
        for ok in [
            "web1",
            "db.internal",
            "a-b_c.d",
            "deploy@web1",
            "10.0.0.5",
            "X",
        ] {
            assert!(valid_host(ok), "{ok}");
        }
        for bad in [
            "",
            "-oProxyCommand=touch /tmp/x",
            "-web",
            "web 1",
            "web;id",
            "web$(id)",
            "a@-b",
            "@web",
            "web@",
            "a@b@c",
            "web\n",
            "web/../x",
            "*",
            "web*",
            "h\u{e9}",
            "'web'",
            &"a".repeat(254),
        ] {
            assert!(!valid_host(bad), "{bad:?}");
            assert_eq!(command(&Some("/usr/bin/ssh".into()), bad), None);
        }
    }

    #[test]
    fn sr_16_sr_17_ssh_gets_the_host_as_one_argument_after_two_dashes_and_nothing_else() {
        assert_eq!(
            command(&Some("/opt/ssh".into()), "deploy@web1"),
            Some(vec![
                "/opt/ssh".to_string(),
                "--".to_string(),
                "deploy@web1".to_string()
            ])
        );
        let args = command(&Some("/opt/ssh".into()), "web1").unwrap();
        for forbidden in [
            "-A",
            "-X",
            "-Y",
            "ControlMaster",
            "ControlPath",
            "ForwardAgent",
            "-o",
        ] {
            assert!(!args.iter().any(|a| a.contains(forbidden)), "{forbidden}");
        }
    }

    #[test]
    fn fr_17_hosts_without_wildcards_are_listed_including_included_files() {
        let d = std::env::temp_dir().join(format!("muster-ssh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("conf.d")).unwrap();
        std::fs::write(d.join("config"), "# comment\nHost web1 web2 *.corp !bad\n  HostName 10.0.0.1\nhost=db\nHost \"quoted\"\nHost -oProxyCommand=x\nInclude conf.d/*.conf missing\nHost *\n  ForwardAgent no\nHost web1\n").unwrap();
        std::fs::write(d.join("conf.d/a.conf"), "Host inner\nInclude ../config\n").unwrap();
        std::fs::write(d.join("conf.d/b.txt"), "Host skipped\n").unwrap();
        assert_eq!(
            hosts_in(&d.join("config")),
            ["web1", "web2", "db", "quoted", "inner"]
        );
        assert!(hosts_in(&d.join("nothing")).is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
