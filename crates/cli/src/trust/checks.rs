use super::{JOBS, each, probe, prompt, unchanged};
use muster_server::inventory::{self, Machine};
use std::{
    fs,
    io::{self, IsTerminal, Read},
    process::{Command, Stdio},
    time::Instant,
};

fn metrics(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.lines().last().unwrap_or("").split_ascii_whitespace();
    let valid = fields.next() == Some("muster");
    let values: [String; 3] = std::array::from_fn(|_| {
        fields
            .next()
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|v| valid && *v <= 100)
            .map_or_else(|| "-".into(), |v| format!("{v}%"))
    });
    format!("{:>5} {:>5} {:>5}", values[0], values[1], values[2])
}

pub fn dashboard(id: &str, stamp: Option<&str>) -> Result<String, String> {
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    loop {
        let hosts = match stamp {
            Some(s) => unchanged(id, s)?,
            None => inventory::load()?,
        };
        let chosen: Vec<_> = hosts
            .iter()
            .filter(|(name, m)| name.as_str() == id || m.cluster == id)
            .collect();
        if chosen.is_empty() {
            return Err("unknown inventory target".into());
        }
        if interactive {
            print!("\x1b[2J\x1b[H");
        }
        println!(
            "Fleet · {id} · {} hosts · Linux snapshot\n{:<16} {:<15} {:>5} {:>5} {:>5} {:>8}  SSH",
            chosen.len(),
            "HOST",
            "ROLE",
            "CPU",
            "RAM",
            "/var",
            "TOTAL"
        );
        let mut connected = 0;
        each(
            &chosen,
            JOBS,
            |(_, m)| {
                let start = Instant::now();
                let (ok, label, data) = ssh_sample(m, include_str!("../metrics.sh"))
                    .unwrap_or_else(|e| (false, e, vec![]));
                (
                    ok,
                    label,
                    metrics(if ok { &data } else { &[] }),
                    start.elapsed().as_millis(),
                )
            },
            |(_, m), (ok, label, values, ms)| {
                connected += usize::from(ok);
                println!("{:<16} {:<15} {values} {ms:>6}ms  {label}", m.name, m.role);
            },
        );
        println!(
            "\n{connected}/{} probes succeeded · total includes 1s CPU sample · - unavailable",
            chosen.len()
        );
        if !interactive || prompt("[r] Refresh   Enter to close")? != "r" {
            return Ok(String::new());
        }
    }
}

/// A connection that can only read: strict, silent and without fallback on every hop.
pub struct ReadOnly {
    pub argv: Vec<String>,
    // The gateway's own ssh reads its settings from here until it has connected.
    _config: fs::File,
}

pub fn read_only(m: &Machine) -> Result<ReadOnly, String> {
    let mut argv = m.command(&None).ok_or("missing ssh")?;
    argv.splice(
        1..1,
        [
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
            "-oRemoteCommand=none",
        ]
        .map(String::from),
    );
    let _config = probe::overlay(&mut argv)?;
    Ok(ReadOnly { argv, _config })
}

pub(super) fn health(m: &Machine) -> Result<(bool, String), String> {
    ssh_sample(m, "true").map(|(ok, label, _)| (ok, label))
}
fn ssh_sample(m: &Machine, command: &str) -> Result<(bool, String, Vec<u8>), String> {
    let route = read_only(m)?;
    // In the foreground, so Ctrl+C also reaches the connection.
    let mut child = Command::new("/usr/bin/timeout")
        .args(["--foreground", "-k", "1", "8"])
        .args(&route.argv)
        .arg(command)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let output = child.stdout.take().ok_or("missing SSH output")?;
    let data = std::thread::spawn(move || {
        let mut data = Vec::new();
        let _ = output.take(4096).read_to_end(&mut data);
        data
    });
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
        explain(m, status.code(), &String::from_utf8_lossy(&bytes)),
        data.join().unwrap_or_default(),
    ))
}

/// Names the cause only where OpenSSH states it. The text is a hint, never a reason to change trust.
pub fn explain(m: &Machine, code: Option<i32>, msg: &str) -> String {
    let said = |parts: &[&str]| parts.iter().any(|p| msg.contains(p));
    let cause = match code {
        Some(0) => return "Connected".into(),
        Some(124 | 137) | None => "Timed out",
        Some(255) if said(&["REMOTE HOST IDENTIFICATION HAS CHANGED"]) => "Host key changed",
        Some(255) if said(&["Host key verification failed"]) => "Untrusted host key",
        Some(255) if said(&["Permission denied ("]) => "Authentication failed",
        Some(255) if said(&["Could not resolve hostname"]) => "Unknown host name",
        Some(255)
            if said(&[
                "Connection refused",
                "Connection timed out",
                "No route to host",
                "Network is unreachable",
            ]) =>
        {
            "Unreachable"
        }
        Some(255) => "SSH failed, cause unknown",
        Some(_) => return "Connected, but the remote command failed".into(),
    };
    if m.jump.is_empty() || m.jump == "none" {
        cause.into()
    } else {
        format!("{cause} (gateway {} or host)", m.jump)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::SAMPLE;

    #[test]
    fn format_probe_only_accepts_percentages() {
        assert_eq!(metrics(b"banner\nmuster 12 100 0\n"), "  12%  100%    0%");
        assert_eq!(metrics(b"muster 101 - \x1b[2J"), "    -     -     -");
    }

    #[test]
    fn ns_36_checks_are_bounded_and_keep_their_names() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let items: Vec<usize> = (0..50).collect();
        let start = Instant::now();
        let mut seen = Vec::new();
        let slow = |i: &usize| {
            most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(20));
            now.fetch_sub(1, SeqCst);
            i * 2
        };
        each(&items, 8, slow, |i, r| seen.push((*i, r)));
        // One after another this takes a full second.
        assert!(start.elapsed().as_millis() < 700, "{:?}", start.elapsed());
        assert_eq!(most.load(SeqCst), 8);
        seen.sort();
        assert_eq!(seen, (0..50).map(|i| (i, i * 2)).collect::<Vec<_>>());
        each(&[] as &[usize], 8, slow, |_, _| panic!("nothing to do"));
    }

    #[test]
    fn ns_30_reads_are_strict_on_both_hops() {
        let inv = inventory::parse(SAMPLE).unwrap();
        for jump in ["gateway.example.invalid", "none", ""] {
            let mut m = inv["demo-lab/master-0"].clone();
            m.jump = jump.into();
            let route = read_only(&m).unwrap();
            assert_eq!(route.argv[1], "-F");
            let gateway = fs::read_to_string(&route.argv[2]).unwrap();
            assert!(gateway.starts_with("Host *\n  StrictHostKeyChecking yes\n"));
            let args = route.argv[3..].join(" ");
            for option in [
                "StrictHostKeyChecking=yes",
                "UpdateHostKeys=no",
                "BatchMode=yes",
            ] {
                assert!(args.contains(option));
            }
            let plain = m.command(&None).unwrap();
            assert!(route.argv.ends_with(&plain[1..]));
            let path = route.argv[2].clone();
            // Another test may take the number over, so compare the file itself.
            let file = || {
                use std::os::unix::fs::MetadataExt;
                fs::metadata(&path).map(|m| (m.dev(), m.ino())).ok()
            };
            let before = file();
            drop(route);
            assert!(before.is_some() && file() != before);
        }
    }

    #[test]
    fn ns_30_causes_are_named_only_when_stated() {
        let inv = inventory::parse(SAMPLE).unwrap();
        let mut m = inv["demo-lab/master-0"].clone();
        m.jump = "none".into();
        for (code, text, want) in [
            (Some(0), "Permission denied (x)", "Connected"),
            (
                Some(1),
                "Host key verification failed.",
                "Connected, but the remote command failed",
            ),
            (Some(124), "", "Timed out"),
            (
                Some(255),
                "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.",
                "Host key changed",
            ),
            (
                Some(255),
                "Host key verification failed.",
                "Untrusted host key",
            ),
            (
                Some(255),
                "a@b: Permission denied (publickey).",
                "Authentication failed",
            ),
            (
                Some(255),
                "connect to host b port 22: Connection refused",
                "Unreachable",
            ),
            (
                Some(255),
                "ssh: Could not resolve hostname b",
                "Unknown host name",
            ),
            (Some(255), "something else", "SSH failed, cause unknown"),
        ] {
            assert_eq!(explain(&m, code, text), want);
        }
        m.jump = "gw".into();
        assert_eq!(
            explain(&m, Some(255), "Connection refused"),
            "Unreachable (gateway gw or host)"
        );
    }
}
