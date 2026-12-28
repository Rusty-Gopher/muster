//! Read a single external table, or its watch stream, without contacting a cluster.
use muster_server::inventory::{Inventory, load};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

fn ratio(value: &str) -> Option<bool> {
    let (a, b) = value.split_once('/')?;
    Some(a.parse::<u32>().ok()? == b.parse::<u32>().ok()?)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rollout {
    Healthy,
    Updating,
    Unavailable,
}

pub struct Replicas {
    pub state: Rollout,
    detail: String,
}

/// NAME READY UP-TO-DATE AVAILABLE. Ready replicas can be old ones, or not yet available.
pub fn replicas(line: &str) -> Option<Replicas> {
    let mut fields = line.split_whitespace().skip(1);
    let ready = fields.next()?;
    let (have, want) = ready.split_once('/')?;
    let (have, want) = (have.parse::<u32>().ok()?, want.parse::<u32>().ok()?);
    let mut count = || match fields.next() {
        None => Some(want),
        Some(v) => v.parse::<u32>().ok(),
    };
    let (updated, available) = (count()?, count()?);
    let (state, note) = if want == 0 && have == 0 {
        (Rollout::Healthy, "scaled to zero")
    } else if have < want || available < want {
        (Rollout::Unavailable, "unavailable")
    } else if updated < want || have > want {
        (Rollout::Updating, "update in progress")
    } else {
        (Rollout::Healthy, "ready")
    };
    Some(Replicas {
        state,
        detail: format!("{ready} {note}  updated {updated}  available {available}"),
    })
}
fn percent(value: &str) -> Option<u32> {
    value.strip_suffix('%')?.parse().ok()
}

fn row(kind: &str, line: &str, inventory: &Inventory, cluster: &str) -> Option<(bool, String)> {
    let mut fields = line.split_whitespace();
    let name = fields.next()?;
    if !name.as_bytes().first()?.is_ascii_alphanumeric() || name.len() > 253 {
        return None;
    }
    let status = fields.next()?;
    let (warning, detail) = match kind {
        "nodes" => {
            let ready = status.split(',').next()?;
            if !matches!(ready, "Ready" | "NotReady" | "Unknown") {
                return None;
            }
            (ready != "Ready", status.into())
        }
        "pods" => {
            let state = fields.next()?;
            let restarts = fields.next()?.parse::<u32>().ok()?;
            let ready = ratio(status)?;
            (
                !matches!(state, "Completed" | "Succeeded") && (state != "Running" || !ready),
                format!("{status} {state}  restarts {restarts}"),
            )
        }
        "deployments" => {
            let r = replicas(line)?;
            (r.state != Rollout::Healthy, r.detail)
        }
        "metrics" => {
            let cpu = fields.next()?;
            let mem = fields.next()?;
            let mp = fields.next()?;
            let (c, m) = (percent(cpu)?, percent(mp)?);
            (
                c >= 90 || m >= 90,
                format!("CPU {status} {cpu}  RAM {mem} {mp}"),
            )
        }
        _ => return None,
    };
    let machine = if matches!(kind, "nodes" | "metrics") {
        let short = name.split('.').next()?;
        inventory
            .get(&format!("{cluster}/{short}"))
            .map_or("", |m| m.machine.as_str())
    } else {
        ""
    };
    Some((
        warning,
        format!(
            "{} {name:<36} {machine:<16} {detail}",
            if warning { "!" } else { " " }
        ),
    ))
}

pub fn stream(args: &[&str]) -> Result<String, String> {
    let [cluster, kind, options @ ..] = args else {
        return Err("monitor CLUSTER nodes|pods|deployments|metrics [--alert]".into());
    };
    if !muster_proto::valid_name(cluster)
        || !matches!(*kind, "nodes" | "pods" | "deployments" | "metrics")
        || !matches!(options, [] | ["--alert"])
    {
        return Err("invalid monitoring options".into());
    }
    if rustix::termios::isatty(std::io::stdin()) {
        return Err("pipe a single-namespace table without headers into monitor".into());
    }
    let inventory = load()?;
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stdout().lock();
    let mut last = None::<Instant>;
    let mut count = 0;
    let mut warnings = 0;
    let mut bytes = Vec::new();
    loop {
        use std::io::Read;
        bytes.clear();
        let size = input
            .by_ref()
            .take(8193)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| e.to_string())?;
        if size == 0 {
            break;
        }
        if size > 8192
            || bytes
                .iter()
                .any(|b| !b.is_ascii_graphic() && !matches!(b, b' ' | b'\n' | b'\t' | b'\r'))
        {
            return Err("invalid or oversized monitoring row".into());
        }
        let line = std::str::from_utf8(&bytes).map_err(|_| "invalid table")?;
        if line.trim().is_empty() {
            continue;
        }
        let (warning, text) = row(kind, line, &inventory, cluster)
            .ok_or("unexpected table format, use --no-headers")?;
        if warning {
            warnings += 1u64;
            if !options.is_empty()
                && last.is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
                && std::env::var("MUSTER").as_deref() == Ok("1")
                && rustix::termios::isatty(std::io::stdout())
            {
                out.write_all(b"\x1b]7717;complete\x07")
                    .map_err(|e| e.to_string())?;
                last = Some(Instant::now());
            }
        }
        writeln!(out, "{cluster} {text}").map_err(|e| e.to_string())?;
        count += 1u64;
    }
    if count == 0 {
        return Err("no monitoring data".into());
    }
    if warnings > 0 {
        return Err(format!("{warnings} warning rows in {count} observations"));
    }
    Ok(format!("{count} observations, no warnings"))
}

#[test]
fn readiness_and_usage() {
    let inv =
        muster_server::inventory::parse(include_str!("../../../examples/inventory.example.yaml"))
            .unwrap();
    let check = |k, s| row(k, s, &inv, "demo-lab").unwrap();
    assert!(
        check("nodes", "master-0.example.invalid Ready")
            .1
            .contains("rack-a02")
    );
    assert!(check("nodes", "master-0 NotReady").0);
    assert!(check("pods", "api 0/1 CrashLoopBackOff 1").0);
    assert!(!check("pods", "job 0/1 Completed 0").0);
    assert!(check("metrics", "master-0 250m 10% 12Gi 92%").0);
    assert!(!check("deployments", "api 3/3").0);
    for (line, warns, note) in [
        ("api 3/3 3 3 12m", false, "ready"),
        ("api 1/1 0 0 12m", true, "unavailable"),
        ("api 3/3 1 3 12m", true, "update in progress"),
        ("api 3/3 3 2 12m", true, "unavailable"),
        ("api 0/0 0 0 12m", false, "scaled to zero"),
        ("api 1/0 0 0 12m", true, "update in progress"),
        ("api 0/2 2 0 12m", true, "unavailable"),
    ] {
        let (warning, text) = check("deployments", line);
        assert!(warning == warns && text.contains(note), "{line}: {text}");
    }
    assert!(row("deployments", "api 1/1 x 1", &inv, "demo-lab").is_none());
}
