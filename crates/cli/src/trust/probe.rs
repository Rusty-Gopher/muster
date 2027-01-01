use muster_server::inventory::Machine;
use std::{
    fs,
    io::{Read, Write},
    process::{Command, Stdio},
};

// OpenSSH invokes this local helper during host key lookup. Fail the
// HOSTNAME lookup deliberately, before destination authentication.
pub fn capture(token: &str, reason: &str, kind: &str, blob: &str) -> std::process::ExitCode {
    use std::process::ExitCode;
    if reason == "ORDER" {
        return ExitCode::SUCCESS;
    }
    if reason == "HOSTNAME"
        && kind == "ssh-ed25519"
        && token.len() == 32
        && token.bytes().all(|b| b.is_ascii_hexdigit())
        && blob.len() == 68
        && blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
    {
        eprintln!("muster-key-{token} {blob}");
    }
    ExitCode::FAILURE
}

// Bind the callback to this invocation. Never interpret ordinary SSH
// diagnostics (or jump host banners) as candidate key material.
pub(super) fn candidate(cmd: &[String]) -> Result<String, String> {
    let mut random = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .map_err(|e| e.to_string())?;
    let token = format!("{:032x}", u128::from_ne_bytes(random));
    let callback = format!(
        "KnownHostsCommand=/proc/{}/exe __hostkey {token} %I %t %K",
        std::process::id()
    );
    let mut child = probe(cmd, &callback)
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
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.code() != Some(255) || bytes.len() > 65536 {
        return Err("SSH key review failed or timed out".into());
    }
    extract(&bytes, &token)
}

fn probe(cmd: &[String], callback: &str) -> Command {
    let mut command = Command::new("/usr/bin/timeout");
    command
        .args([
            "-k",
            "2",
            "20",
            &cmd[0],
            "-T",
            "-N",
            "-S",
            "none",
            "-oConnectTimeout=10",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-oBatchMode=yes",
            "-oPreferredAuthentications=none",
            "-oPermitLocalCommand=no",
            "-oForwardAgent=no",
            "-oClearAllForwardings=yes",
            "-oHostKeyAlgorithms=ssh-ed25519",
            "-oLogLevel=QUIET",
            "-o",
            callback,
        ])
        .args(&cmd[1..]);
    command
}

fn extract(bytes: &[u8], token: &str) -> Result<String, String> {
    let prefix = format!("muster-key-{token} ");
    let mut keys = bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| line.strip_prefix(prefix.as_bytes()));
    let key = keys.next().ok_or(
        "no Ed25519 key from destination, check the inventory route, jump host trust and OpenSSH KnownHostsCommand support",
    )?;
    if keys.next().is_some()
        || key.len() != 68
        || !key
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(b))
    {
        return Err("invalid or ambiguous SSH key response".into());
    }
    String::from_utf8(key.to_vec()).map_err(|e| e.to_string())
}

// ssh -G may bracket numeric addresses and normalize decimal ports.
// Compare the components, including the jump user and any explicit port.
fn jump_parts(value: &str) -> Option<(&str, &str, Option<u16>)> {
    let (user, endpoint) = value.split_once('@').unwrap_or(("", value));
    let (host, port) = match endpoint.rsplit_once(':') {
        Some((host, port)) => (host, Some(port.parse().ok()?)),
        None => (endpoint, None),
    };
    let host = host
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(host);
    Some((user, host, port))
}

pub(super) fn route_matches(m: &Machine, settings: &str) -> bool {
    let get = |key: &str| settings.lines().find_map(|s| s.strip_prefix(key));
    let jump_ok = match (m.jump.as_str(), get("proxyjump ")) {
        ("" | "none", None | Some("none")) => true,
        ("" | "none", _) | (_, None) => false,
        (expected, Some(actual)) => {
            jump_parts(expected).is_some_and(|parts| Some(parts) == jump_parts(actual))
        }
    };
    get("hostname ") == Some(m.address.as_str())
        && get("port ").and_then(|p| p.parse::<u16>().ok()) == Some(m.port.unwrap_or(22))
        && jump_ok
        && ["proxycommand ", "hostkeyalias ", "knownhostscommand "]
            .iter()
            .all(|key| get(key).is_none())
}

pub(super) fn fingerprint(kind: &str, blob: &str) -> Result<String, String> {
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

// ProxyJump starts a separate ssh client. It inherits -F but not the
// destination's -o options. Keep the overlay alive through the handshake
// without writing configuration or copying identity material to disk.
pub(super) fn review_config(cmd: &mut Vec<String>) -> Result<Option<fs::File>, String> {
    if cmd.get(1).map(String::as_str) != Some("-J") || cmd.get(2).is_some_and(|j| j == "none") {
        return Ok(None);
    }
    overlay(cmd).map(Some)
}

pub(super) fn overlay(cmd: &mut Vec<String>) -> Result<fs::File, String> {
    use rustix::fs::{MemfdFlags, memfd_create};
    use std::os::fd::AsRawFd;
    let mut config = fs::File::from(
        memfd_create("muster-review", MemfdFlags::CLOEXEC).map_err(|e| e.to_string())?,
    );
    config
        .write_all(
            b"Host *
  StrictHostKeyChecking yes
  UpdateHostKeys no
  BatchMode yes
  ForwardAgent no
  PermitLocalCommand no
  ControlPath none
  Include ~/.ssh/config
Host *
  Include /etc/ssh/ssh_config
",
        )
        .map_err(|e| e.to_string())?;
    let path = format!("/proc/{}/fd/{}", std::process::id(), config.as_raw_fd());
    cmd.splice(1..1, ["-F".to_string(), path]);
    Ok(config)
}

#[cfg(test)]
mod route_tests {
    use super::*;
    use crate::trust::SAMPLE;
    use muster_server::inventory;

    #[test]
    fn gateway_defaults_override_and_direct_exception() {
        let yaml = SAMPLE
            .replace("gateway.example.invalid", "ops@192.0.2.1:2222")
            .replace("role: worker", "role: worker\n        jump_host: none")
            .replace(
                "user: admin",
                "user: admin\n        jump_host: other.example.invalid\n        port: 2201",
            );
        let inv = inventory::parse(&yaml).unwrap();
        for (name, via, reported, port) in [
            (
                "master-0",
                "ops@192.0.2.1:2222",
                "proxyjump ops@[192.0.2.1]:2222",
                22,
            ),
            (
                "provisioner",
                "other.example.invalid",
                "proxyjump other.example.invalid",
                2201,
            ),
            ("worker-0", "none", "", 22),
        ] {
            let m = &inv[&format!("demo-lab/{name}")];
            let cmd = m.command(&None).unwrap();
            assert_eq!(cmd[2], via);
            let probe = probe(&cmd, "KnownHostsCommand=test");
            let args = probe
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(args.ends_with(&cmd[1..].iter().map(String::as_str).collect::<Vec<_>>()));
            assert!(args.contains(&"-oStrictHostKeyChecking=yes"));
            let settings = format!("hostname {}\nport {port}\n{reported}\n", m.address);
            assert!(route_matches(m, &settings));
            assert!(!route_matches(
                m,
                &format!("{settings}proxycommand alternate\n")
            ));
            assert!(!route_matches(
                m,
                &settings.replace("hostname ", "hostname other-")
            ));
            if via != "none" {
                assert!(!route_matches(m, &settings.replace(reported, "")));
                assert!(!route_matches(
                    m,
                    &settings.replace(reported, "proxyjump wrong")
                ));
            }
        }
    }

    #[test]
    fn jump_review_applies_read_only_options_to_both_clients() {
        let inv = inventory::parse(SAMPLE).unwrap();
        let mut cmd = inv["demo-lab/master-0"].command(&None).unwrap();
        let original = cmd.clone();
        let _file = review_config(&mut cmd).unwrap().unwrap();
        assert_eq!(cmd[1], "-F");
        assert_eq!(cmd[3..], original[1..]);
        let config = fs::read_to_string(&cmd[2]).unwrap();
        for setting in [
            "StrictHostKeyChecking yes",
            "UpdateHostKeys no",
            "BatchMode yes",
            "ControlPath none",
        ] {
            assert!(config.contains(setting));
        }
        let mut direct = vec!["ssh".into(), "-J".into(), "none".into()];
        assert!(review_config(&mut direct).unwrap().is_none());
    }

    #[test]
    fn direct_inventory_never_silently_changes_route() {
        let inv = inventory::parse(&SAMPLE.replace("    jump_host: gateway.example.invalid\n", ""))
            .unwrap();
        let m = &inv["demo-lab/master-0"];
        let settings = format!("hostname {}\nport 22\n", m.address);
        assert!(route_matches(m, &settings));
        assert!(!route_matches(
            m,
            &format!("{settings}proxyjump unexpected\n")
        ));
        assert!(!route_matches(
            m,
            &format!("{settings}knownhostscommand external\n")
        ));
        assert!(!m.command(&None).unwrap().iter().any(|a| a == "-J"));
    }

    #[test]
    fn only_a_single_matching_callback_is_accepted() {
        let blob = "A".repeat(68);
        let line = format!("muster-key-abc {blob}\n");
        assert_eq!(extract(line.as_bytes(), "abc").unwrap(), blob);
        assert!(extract(line.as_bytes(), "other").is_err());
        assert!(extract(line.repeat(2).as_bytes(), "abc").is_err());
        assert!(extract(b"muster-key-abc bad\x1b\n", "abc").is_err());
        assert!(extract(b"Host key verification failed.\n", "abc").is_err());
    }
}
