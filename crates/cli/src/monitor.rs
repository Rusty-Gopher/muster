//! Read a single external table, or its watch stream, without contacting a cluster.
use muster_server::inventory::{Inventory, load};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

fn ratio(value: &str) -> Option<bool> {
    let (a, b) = value.split_once('/')?;
    Some(a.parse::<u32>().ok()? == b.parse::<u32>().ok()?)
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
        "deployments" => (!ratio(status)?, format!("{status} ready")),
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
}
