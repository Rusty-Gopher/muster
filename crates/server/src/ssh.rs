//! Host names from the user's SSH config, and the one way muster starts `ssh` (FR-17, SR-16, SR-17).

use rustix::fs::{Mode, OFlags};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const MAX_HOSTS: usize = 500;
const MAX_DEPTH: usize = 4;
const MAX_FILE: u64 = 1 << 20;
const MAX_FILES: usize = 64;
const MAX_SCAN: usize = 2000;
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
        .take(MAX_SCAN)
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| matches(file, n)))
        .take(MAX_FILES)
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// Reads a config file without trusting it: regular files only, never blocking, bounded size.
fn read_bounded(path: &Path) -> Option<(String, (u64, u64))> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(fd);
    let md = file.metadata().ok().filter(|m| m.is_file())?;
    let mut text = String::new();
    file.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_FILE).then_some((text, (md.dev(), md.ino())))
}

#[derive(Default)]
struct Walk {
    hosts: Vec<String>,
    seen: Vec<(u64, u64)>,
}

impl Walk {
    fn file(&mut self, path: &Path, base: &Path, depth: usize) {
        if depth > MAX_DEPTH || self.seen.len() >= MAX_FILES || self.hosts.len() >= MAX_HOSTS {
            return;
        }
        let Some((text, identity)) = read_bounded(path) else {
            return;
        };
        // Each file is read once, so an Include loop or a repeated Include costs nothing more.
        if self.seen.contains(&identity) {
            return;
        }
        self.seen.push(identity);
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
                        && !self.hosts.iter().any(|h| h == name)
                        && self.hosts.len() < MAX_HOSTS
                    {
                        self.hosts.push(name.to_string());
                    }
                }
            } else if key.eq_ignore_ascii_case("include") {
                for spec in rest.split_whitespace().take(MAX_FILES) {
                    for file in included(spec, base) {
                        self.file(&file, base, depth + 1);
                    }
                }
            }
        }
    }
}

/// Every `Host` name without wildcards in `config` and the files it includes.
pub fn hosts_in(config: &Path) -> Vec<String> {
    let mut walk = Walk::default();
    walk.file(config, config.parent().unwrap_or(Path::new("/")), 0);
    walk.hosts
}

/// Forwarding turned on for every host or for a wildcard pattern (SR-17). Looks at this file only.
pub fn forwarding_warnings(config: &Path) -> Vec<String> {
    let Some((text, _)) = read_bounded(config) else {
        return Vec::new();
    };
    let mut scope = "every host (set before any Host line)".to_string();
    let mut wide = true;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let (key, rest) = line
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or((line, ""));
        let rest = rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
            .trim_matches('"');
        if key.eq_ignore_ascii_case("host") {
            wide = rest
                .split_whitespace()
                .any(|p| p.contains('*') || p.contains('?'));
            scope = format!("Host {}", clean(rest));
        } else if key.eq_ignore_ascii_case("match") {
            wide = true;
            scope = format!("Match {}", clean(rest));
        } else if wide && rest.eq_ignore_ascii_case("yes") && out.len() < 20 {
            for (name, what) in [
                ("forwardagent", "agent forwarding"),
                ("forwardx11", "X11 forwarding"),
            ] {
                if key.eq_ignore_ascii_case(name) {
                    out.push(format!("{what} is on for {scope}; a compromised server could use your keys or display"));
                }
            }
        }
    }
    out
}

fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(60).collect()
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

    #[test]
    fn sr_16_hostile_include_files_cannot_hang_or_flood_the_picker() {
        let d = std::env::temp_dir().join(format!("muster-ssh-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("many")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            d.join("pipe"),
            rustix::fs::FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        std::os::unix::fs::symlink("/dev/zero", d.join("zero")).unwrap();
        std::fs::write(d.join("huge"), vec![b'#'; (MAX_FILE + 10) as usize]).unwrap();
        for i in 0..300 {
            std::fs::write(d.join(format!("many/{i}.conf")), format!("Host many{i}\n")).unwrap();
        }
        let loops = "Include config\n".repeat(5000);
        std::fs::write(d.join("config"), format!("Host first\n{loops}Include pipe zero huge /dev/zero /proc/self/mem many/*.conf\nHost last\n")).unwrap();
        let start = std::time::Instant::now();
        let hosts = hosts_in(&d.join("config"));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(
            (
                hosts.first().map(String::as_str),
                hosts.last().map(String::as_str)
            ),
            (Some("first"), Some("last"))
        );
        assert!(
            hosts.len() <= MAX_FILES + 2 && hosts.iter().filter(|h| *h == "first").count() == 1,
            "{}",
            hosts.len()
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sr_17_forwarding_for_wildcard_hosts_is_reported() {
        let d = std::env::temp_dir().join(format!("muster-ssh-fwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a"), "ForwardX11 yes\nHost one\n  ForwardAgent yes\nHost *.corp two\n  ForwardAgent=yes\n  ForwardX11 no\nHost *\n  forwardagent \"yes\"\nMatch all\n  ForwardAgent yes\n").unwrap();
        let w = forwarding_warnings(&d.join("a"));
        assert_eq!(w.len(), 4, "{w:?}");
        assert!(
            w[0].starts_with("X11 forwarding is on for every host")
                && w[1].contains("Host *.corp two")
                && w[2].contains("Host *")
                && w[3].contains("Match all")
        );
        std::fs::write(
            d.join("b"),
            "Host one two\n  ForwardAgent yes\nHost *\n  ForwardAgent no\n",
        )
        .unwrap();
        assert!(forwarding_warnings(&d.join("b")).is_empty());
        assert!(forwarding_warnings(&d.join("missing")).is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
