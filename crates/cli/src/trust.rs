//! Interactive OpenSSH maintenance. Never inspect terminal output to authorize a change.
mod checks;
mod probe;
mod rotation;

use checks::health;
pub use checks::{ReadOnly, dashboard, explain, read_only};
pub use probe::capture;
use rotation::{Scan, TrustFile, confirm, scan};

use muster_server::inventory::{self, Machine};
use std::io::{self, IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Instant;

#[cfg(test)]
const SAMPLE: &str = include_str!("../../../examples/inventory.example.yaml");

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
        && change.had_ed25519()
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
