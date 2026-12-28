//! One confirmed request opens two cluster reads and the chosen SSH hosts. Nothing here repeats itself.
use crate::cluster::{Target, rank, target};
use crate::fleet::open_once;
use crate::kube::plan;
use crate::trust::{STALE, prompt, unchanged};
use muster_server::incident::{Kind, MAX_HOSTS, Scope};
use muster_server::inventory::{self, Inventory, Machine};
use std::os::unix::process::CommandExt;

const USAGE: &str = "expected incident [--via CLUSTER/HOST] [--kubeconfig PATH] [oc|kubectl] CONTEXT NAMESPACE [CLUSTER/HOST ...]";

fn describe(id: &str, m: &Machine) -> String {
    let user = if m.user.is_empty() {
        String::new()
    } else {
        format!("{}@", m.user)
    };
    let port = m.port.map_or(String::new(), |p| format!(":{p}"));
    let route = match m.jump.as_str() {
        "" => "route from your SSH settings".to_string(),
        "none" => "direct".into(),
        jump => format!("through {jump}"),
    };
    let mark = if m.style.production {
        "PRODUCTION"
    } else if m.environment.is_empty() {
        "environment not set"
    } else {
        &m.environment
    };
    format!("{id} · {user}{}{port} · {route} · {mark}", m.address)
}

fn heading(kind: Kind, scope: &Scope) -> String {
    match kind {
        Kind::Health => format!("Node health, whole cluster · context {}", scope.context),
        Kind::Warnings => format!(
            "Warning events · context {} · namespace {}",
            scope.context, scope.namespace
        ),
    }
}

/// Everything that will run, from the same builders that will run it.
fn preview(scope: &Scope, hosts: &[String], known: &Inventory) -> Result<String, String> {
    let mut out = vec!["This opens a new workspace.".to_string(), String::new()];
    let mut production = false;
    let mut host = |id: &str| {
        let m = known
            .get(id)
            .ok_or(format!("unknown inventory host {id}"))?;
        production |= m.style.production;
        Ok::<_, String>(describe(id, m))
    };
    out.push(if scope.via.is_empty() {
        format!("{} on this machine, once each", scope.client)
    } else {
        format!("{} on {}, once each", scope.client, host(&scope.via)?)
    });
    if !scope.kubeconfig.is_empty() {
        out.push(format!("  kubeconfig {}", scope.kubeconfig));
    }
    for kind in Kind::ALL {
        let argv = plan(&[
            &scope.client,
            &scope.context,
            &scope.namespace,
            kind.action(),
        ])?;
        out.push(format!("  {}", heading(kind, scope)));
        out.push(format!("    {}", argv.join(" ")));
    }
    out.push(String::new());
    if hosts.is_empty() {
        out.push("No SSH hosts".into());
    } else {
        out.push(format!("SSH to {} host(s)", hosts.len()));
        for id in hosts {
            out.push(format!("  {}", host(id)?));
        }
    }
    out.push(String::new());
    if production {
        out.push("PRODUCTION hosts are included.".into());
    }
    out.push("A context name does not prove which cluster it reaches.".into());
    out.push(
        "After a restart the checks come back as plain shells and SSH stays disconnected.".into(),
    );
    Ok(out.join("\n"))
}

pub fn run(session: &str, args: &[&str]) -> Result<String, String> {
    if args.is_empty() {
        return Err(USAGE.into());
    }
    let (
        Target {
            client,
            via,
            config,
        },
        rest,
    ) = target(args);
    let [context, namespace, hosts @ ..] = rest else {
        return Err(USAGE.into());
    };
    let mut hosts: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
    let total = hosts.len();
    hosts.sort();
    hosts.dedup();
    if hosts.len() != total || total > MAX_HOSTS {
        return Err(format!("choose up to {MAX_HOSTS} different hosts"));
    }
    if via.is_none() && config.is_some_and(|p| !p.starts_with('/')) {
        return Err("give the full kubeconfig path, the checks run in another directory".into());
    }
    let known = inventory::load()?;
    let via = via.unwrap_or_default();
    let scope = Scope {
        client: client.into(),
        context: context.to_string(),
        namespace: namespace.to_string(),
        via: via.into(),
        stamp: inventory::stamp(&known, via),
        kubeconfig: config.unwrap_or_default().into(),
    };
    let text = preview(&scope, &hosts, &known)?;
    // Finds a missing client or a refused path now; it starts nothing.
    reader(&scope).command(&[context, namespace, Kind::Health.action()])?;
    println!("{text}\n");
    if !matches!(prompt("Open it? [y/N]")?.as_str(), "y" | "Y" | "yes") {
        return Err("cancelled, nothing was started".into());
    }
    let now = inventory::load()?;
    let same = |id: &str| inventory::stamp(&now, id) == inventory::stamp(&known, id);
    if !same(via) || !hosts.iter().all(|h| same(h)) {
        return Err(format!("nothing was started: {STALE}"));
    }
    open_once(session, "incident", &scope.manifest(&hosts))
        .map(|done| format!("{done}. Look at pod logs with muster kube pick."))
        .map_err(|e| format!("nothing was opened: {e}"))
}

fn reader(scope: &Scope) -> Target<'_> {
    let set = |v: &'_ str| !v.is_empty();
    Target {
        client: &scope.client,
        via: Some(scope.via.as_str()).filter(|v| set(v)),
        config: Some(scope.kubeconfig.as_str()).filter(|v| set(v)),
    }
}

/// Runs in the pane: one bounded read, then an ordinary shell in the same place.
pub fn snapshot(kind: &str, scope: &[&str]) -> Result<String, String> {
    let (Some(kind), Some(scope)) = (Kind::parse(kind), Scope::from_args(scope)) else {
        return Err("invalid incident request".into());
    };
    println!("{}\n", heading(kind, &scope));
    let current = if scope.via.is_empty() {
        Ok(())
    } else {
        unchanged(&scope.via, &scope.stamp).map(|_| ())
    };
    let read = current
        .and_then(|_| reader(&scope).snapshot(&[&scope.context, &scope.namespace, kind.action()]));
    match read {
        Ok(text) if text.trim().is_empty() => println!("Nothing to report."),
        Ok(text) if kind == Kind::Health => {
            let mut rows: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            rows.sort_by_key(|l| rank("nodes", l));
            println!("{}", rows.join("\n"));
        }
        Ok(text) => println!("{}", text.trim_end()),
        Err(e) => println!("Not available: {e}"),
    }
    println!("\nThis was read once and is not refreshed. The prompt below is a normal shell.");
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| "/bin/sh".into());
    Err(std::process::Command::new(shell).exec().to_string())
}
