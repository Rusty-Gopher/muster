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

pub fn prompt(label: &str) -> Result<String, String> {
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

pub const STALE: &str =
    "the inventory changed since it was loaded, press Ctrl+B then R and choose the host again";

/// The file must still say what the server showed when the user chose (NS-31).
pub fn unchanged(id: &str, stamp: &str) -> Result<inventory::Inventory, String> {
    let now = inventory::load().map_err(|e| format!("{e}\n{STALE}"))?;
    if inventory::stamp(&now, id) != stamp {
        return Err(STALE.into());
    }
    Ok(now)
}

pub fn menu(id: &str, stamp: &str, key: &str) -> Result<String, String> {
    let result = inventory::load_all().map_err(|e|format!("{e}\n{STALE}")).and_then(|(hosts, local)| {
        if inventory::target_stamp(&hosts, &local, id) != stamp {
            return Err(STALE.into());
        }
        let m = hosts
            .iter()
            .find(|(name, m)| name.as_str() == id || m.cluster == id)
            .map(|(_, m)| m);
        let kube = local
            .get(id)
            .or_else(|| m.and_then(|m| m.kubernetes.as_ref()));
        if m.is_none() && kube.is_none() {
            return Err(STALE.into());
        }
        let selection;
        let action = if key == "menu" {
            selection = prompt(&format!(
                "{id} · [f] Fleet dashboard   [h] SSH health   [k] Review host keys   Enter cancels"
            ))?;
            if !matches!(selection.as_str(), "f" | "h" | "k") {
                return Ok(None);
            }
            unchanged(id, stamp)?;
            selection.as_str()
        } else {
            key
        };
        match action {
            "h" | "k" => check(
                &hosts,
                if action == "h" { "health" } else { "keys" },
                id,
                false,
                JOBS,
            )
            .map(Some),
            "a" => crate::onboarding::test(id).map(Some),
            "u" => crate::onboarding::configure(id).map(Some),
            "m" => crate::onboarding::run(&["cluster", "edit", id]).map(Some),
            "x" => crate::onboarding::run(&["cluster", "remove", id]).map(Some),
            "i" if local.contains_key(id) => Ok(Some(format!("{id} · {}", local[id].summary()))),
            "i" => Ok(Some(
                hosts
                    .values()
                    .filter(|m| m.cluster == id)
                    .map(|m| m.details().join("\n  "))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            )),
            "f" => dashboard(id, Some(stamp)).map(|_| None),
            "b" => {
                if !crate::runbook::has_scope(id)? {
                    return crate::onboarding::add_book(Some(id)).map(Some);
                }
                // A confirmed runbook replaces its process. Keep the menu tab alive for output.
                let status = Command::new("/proc/self/exe")
                    .args(["runbook", "scope", id])
                    .status()
                    .map_err(|e| e.to_string())?;
                Ok(Some(format!("Runbook picker finished ({status})")))
            }
            "o" | "n" | "p" | "c" | "e" | "d" => {
                if kube.is_none() {
                    println!("Kubernetes is not configured for {id}.");
                    match prompt("[c] Configure   [l] Use local oc once   Enter cancel")?.as_str() {
                        "c" => return crate::onboarding::configure(id).map(Some),
                        "l" => (),
                        _ => return Ok(None),
                    }
                }
                let k = kube;
                let target = crate::cluster::Target {
                    client: k.map_or("oc", |k| k.client.as_str()),
                    via: k.and_then(|k| k.via.as_deref()),
                    config: k.and_then(|k| k.kubeconfig.as_deref()),
                };
                let kind = match action {
                    "n" => Some("nodes"),
                    "p" => Some("pods"),
                    "c" => Some("operators"),
                    "e" => Some("events"),
                    "d" => Some("diagnose"),
                    _ => None,
                };
                if action == "c" && target.client != "oc" {
                    return Err("Cluster operators require oc".into());
                }
                target
                    .pick(k.and_then(|k| k.context.as_deref()), kind)
                    .map(|out| (!out.is_empty()).then_some(out))
            }
            _ => Err("Unknown fleet action".into()),
        }
    });
    match result {
        Ok(None) => return Ok(String::new()),
        Ok(Some(out)) => println!("{out}"),
        Err(e) => println!("{e}"),
    }
    prompt("Enter to close")?;
    Ok(String::new())
}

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
                let (ok, label, data) = ssh_sample(m, include_str!("metrics.sh"))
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

#[test]
fn format_probe_only_accepts_percentages() {
    assert_eq!(metrics(b"banner\nmuster 12 100 0\n"), "  12%  100%    0%");
    assert_eq!(metrics(b"muster 101 - \x1b[2J"), "    -     -     -");
}
// Only system OpenSSH and an independently probed destination can trigger review.
pub fn connect(id: &str, stamp: &str, argv: &[&str]) -> Result<String, String> {
    let machine = unchanged(id, stamp)?.remove(id).ok_or(STALE)?;
    let program = argv.first().ok_or("missing ssh")?.to_string();
    if machine.command(&Some(program)).ok_or(STALE)? != argv {
        return Err(STALE.into());
    }
    if machine.command(&None).is_none_or(|system| system != argv) {
        return Err(Command::new(argv[0]).args(&argv[1..]).exec().to_string());
    }
    let mut login = Command::new(argv[0]);
    // Let OpenSSH handle enrollment, unsupported configurations and failed probes.
    if io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && let Ok(store) = TrustFile::load()
        && let Ok(Scan::Changed(change)) = scan(&machine, &store.path)
        && change
            .previous
            .iter()
            .any(|(kind, _)| kind == "ssh-ed25519")
    {
        println!("SSH host key changed · {id} · {}", machine.machine);
        change.show();
        if !confirm(std::slice::from_ref(&change), true)? {
            return Ok("Cancelled. Saved keys unchanged.".into());
        }
        unchanged(id, stamp)?;
        store.apply(&[change])?;
        println!("Connecting to {id}…");
        login.args([
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-S",
            "none",
        ]);
    }
    Err(login.args(&argv[1..]).exec().to_string())
}

pub const JOBS: usize = 8;

pub fn keys(id: &str, check_only: bool) -> Result<String, String> {
    check(&inventory::load()?, "keys", id, check_only, 1)
}

pub fn health_all(id: &str, jobs: &str) -> Result<String, String> {
    let jobs = jobs
        .parse()
        .ok()
        .filter(|n| (1..=32).contains(n))
        .ok_or("--jobs takes 1 to 32")?;
    check(&inventory::load()?, "health", id, false, jobs)
}

/// Runs `work` on every item with at most `jobs` at once; `done` sees each result as it arrives.
fn each<T: Sync, R: Send>(
    items: &[T],
    jobs: usize,
    work: impl Fn(&T) -> R + Sync,
    mut done: impl FnMut(&T, R),
) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(items.len()) {
            let (tx, next, work) = (tx.clone(), &next, &work);
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    if tx.send((i, work(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (i, result) in rx {
            done(&items[i], result);
        }
    });
}

fn check(
    hosts: &inventory::Inventory,
    action: &str,
    id: &str,
    check_only: bool,
    jobs: usize,
) -> Result<String, String> {
    let chosen: Vec<_> = hosts
        .iter()
        .filter(|(name, m)| name.as_str() == id || m.cluster == id)
        .collect();
    let count = chosen.len();
    if count == 0 {
        return Err("unknown inventory target".into());
    }
    let mut failed = 0;
    let title = |name: &str, m: &Machine| format!("{name} · {} · {}", m.address, m.environment);
    if action == "health" {
        let work = |(_, m): &(&String, &Machine)| {
            let start = Instant::now();
            let (ok, label) = health(m).unwrap_or_else(|e| (false, e));
            (ok, format!("{label}  {} ms", start.elapsed().as_millis()))
        };
        each(&chosen, jobs, work, |(name, m), (ok, text)| {
            println!("{}\n  {text}", title(name, m));
            failed += usize::from(!ok);
        });
    } else {
        let store = TrustFile::load()?;
        let mut changes = Vec::new();
        for (name, m) in chosen {
            println!("{}", title(name, m));
            match scan(m, &store.path) {
                Ok(Scan::Unchanged(fp)) => println!("  Unchanged {fp}"),
                Ok(Scan::Changed(change)) => {
                    println!("  Changed (see below)");
                    changes.push((name, change));
                }
                Err(e) => {
                    println!("  {e}");
                    failed += 1;
                }
            }
        }
        let changes: Vec<_> = changes
            .into_iter()
            .map(|(name, change)| {
                println!("\n{name}");
                change.show();
                change
            })
            .collect();
        if failed > 0 {
            println!("Skipped {failed} failed checks. Their keys will stay unchanged.");
        }
        if !check_only && !changes.is_empty() {
            if !confirm(&changes, false)? {
                return Err("Cancelled. Saved keys unchanged.".into());
            }
            unchanged(id, &inventory::stamp(hosts, id))?;
            store.apply(&changes)?;
        }
    }
    if failed > 0 {
        return Err(format!("{failed} of {count} checks failed"));
    }
    Ok(String::new())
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
    let _config = overlay(&mut argv)?;
    Ok(ReadOnly { argv, _config })
}

fn health(m: &Machine) -> Result<(bool, String), String> {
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
fn candidate(cmd: &[String]) -> Result<String, String> {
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

fn route_matches(m: &Machine, settings: &str) -> bool {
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

// ProxyJump starts a separate ssh client. It inherits -F but not the
// destination's -o options. Keep the overlay alive through the handshake
// without writing configuration or copying identity material to disk.
fn review_config(cmd: &mut Vec<String>) -> Result<Option<fs::File>, String> {
    if cmd.get(1).map(String::as_str) != Some("-J") || cmd.get(2).is_some_and(|j| j == "none") {
        return Ok(None);
    }
    overlay(cmd).map(Some)
}

fn overlay(cmd: &mut Vec<String>) -> Result<fs::File, String> {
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

struct TrustFile {
    path: PathBuf,
    original: String,
}

impl TrustFile {
    fn load() -> Result<Self, String> {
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

    fn apply(&self, changes: &[Change]) -> Result<(), String> {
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

enum Scan {
    Unchanged(String),
    Changed(Change),
}

struct Change {
    host: String,
    previous: Vec<(String, String)>,
    next: String,
    rows: Vec<String>,
    blob: String,
}

impl Change {
    fn show(&self) {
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

fn confirm(changes: &[Change], connect: bool) -> Result<bool, String> {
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

fn scan(m: &Machine, path: &Path) -> Result<Scan, String> {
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

#[cfg(test)]
mod route_tests {
    use super::*;
    const SAMPLE: &str = include_str!("../../../examples/inventory.example.yaml");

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
