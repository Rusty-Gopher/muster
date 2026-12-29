//! Interactive, explicitly requested reads. Nothing in the server calls this module.
use crate::kube::{diagnosis, plan};
use crate::monitor::{Rollout, replicas};
use crate::trust::{ReadOnly, explain, read_only};
use muster_client::view::table;
use muster_server::inventory::Machine;
use std::io::{BufRead, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const LIMIT: u64 = 1024 * 1024;
/// Rows shown for each kind of resource in a report.
const SHOWN: usize = 50;
pub struct Target<'a> {
    pub client: &'a str,
    pub via: Option<&'a str>,
    pub config: Option<&'a str>,
}

/// Keep it until the command has ended: the route's settings live as long as it does.
pub struct Query {
    pub argv: Vec<String>,
    route: Option<(ReadOnly, Machine)>,
}

fn executable(client: &str) -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(".local/bin"))
        .into_iter()
        .chain(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from))
        .map(|dir| dir.join(client))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("install {client} in ~/.local/bin, /usr/local/bin or /usr/bin"))
}

fn clean(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| {
            matches!(c, '\n' | '\t')
                || (!c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        })
        .collect()
}

fn query_hint(stderr: &[u8]) -> &'static str {
    let message = String::from_utf8_lossy(stderr);
    if message.contains("x509:") || message.contains("failed to verify certificate") {
        "TLS certificate verification failed. Check the API endpoint and CA in the selected kubeconfig."
    } else if message.contains("Unauthorized") || message.contains("must be logged in") {
        "Check the credentials for this context."
    } else if message.contains("Forbidden") {
        "Check resource permissions for this context and namespace."
    } else {
        "Check context, access and client availability"
    }
}

#[test]
fn cluster_failure_hints_do_not_echo_client_output() {
    assert!(query_hint(b"x509: private-error").starts_with("TLS"));
    for input in ["x509:", "Forbidden", "Unauthorized", "unknown"] {
        assert!(!query_hint(format!("{input} private-error").as_bytes()).contains("private-error"));
    }
}

impl Target<'_> {
    pub fn command(&self, args: &[&str]) -> Result<Query, String> {
        let mut query = vec![self.client];
        query.extend_from_slice(args);
        let mut cmd = plan(&query)?;
        if let Some(path) = self.config {
            if path.is_empty()
                || path.len() > 512
                || !path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
                || path.split('/').any(|p| p == "..")
            {
                return Err("invalid kubeconfig path".into());
            }
            cmd.insert(1, format!("--kubeconfig={path}"));
        }
        if let Some(id) = self.via {
            if cmd.iter().any(|a| a == "port-forward") {
                return Err("forwarding requires a local client".into());
            }
            let inventory = muster_server::inventory::load()?;
            let host = inventory.get(id).ok_or("unknown inventory host")?;
            // OpenSSH joins remote arguments. Every word must be shell inert.
            if !cmd.iter().all(|s| {
                s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-._/:@=".contains(&c))
            }) {
                return Err("unsafe remote argument".into());
            }
            let mut route = read_only(host)?;
            route.argv.extend(cmd);
            Ok(Query {
                argv: route.argv.clone(),
                route: Some((route, host.clone())),
            })
        } else {
            cmd[0] = executable(self.client)?
                .to_str()
                .ok_or("invalid client path")?
                .to_owned();
            Ok(Query {
                argv: cmd,
                route: None,
            })
        }
    }

    fn read(&self, args: &[&str]) -> Result<String, String> {
        let [ctx, ns, "diagnose"] = args else {
            return self.snapshot(args);
        };
        let mut report = String::new();
        let mut failures = 0;
        for kind in diagnosis(self.client) {
            report.push_str(&format!("\n-- {kind} --\n"));
            let query = [*ctx, *ns, *kind];
            let data = match self.snapshot(&query) {
                Ok(data) => data,
                Err(e) => {
                    failures += 1;
                    report.push_str(&format!("Unavailable: {e}\n"));
                    continue;
                }
            };
            report.push_str(&section(kind, &data));
        }
        if failures > 0 {
            return Err(format!(
                "Incomplete diagnostic report ({failures} failed queries)\n{report}"
            ));
        }
        Ok(report)
    }

    pub fn snapshot(&self, args: &[&str]) -> Result<String, String> {
        let query = self.command(args)?;
        let mut child = Command::new("/usr/bin/timeout")
            .args(["--foreground", "-k", "2", "20"])
            .args(&query.argv)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start cluster query: {e}"))?;
        // Classify failures without echoing untrusted client or SSH output.
        let said = child.stderr.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut text = Vec::new();
                let _ = pipe.take(16384).read_to_end(&mut text);
                text
            })
        });
        let mut data = Vec::new();
        let result = child
            .stdout
            .take()
            .ok_or("missing query output")?
            .take(LIMIT + 1)
            .read_to_end(&mut data);
        let status = child.wait().map_err(|e| e.to_string())?;
        if data.len() as u64 > LIMIT {
            return Err("result exceeds 1 MiB, narrow the request".into());
        }
        result.map_err(|_| "could not read query output")?;
        let said = said.and_then(|t| t.join().ok()).unwrap_or_default();
        if let (Some((_, host)), Some(255)) = (&query.route, status.code()) {
            return Err(format!(
                "no connection to {}/{}: {}",
                host.cluster,
                host.name,
                explain(host, status.code(), &String::from_utf8_lossy(&said))
            ));
        }
        if !status.success() {
            let hint = query_hint(&said);
            return Err(format!("cluster query failed ({status}). {hint}"));
        }
        Ok(clean(&data))
    }

    fn forward(&self, args: &[&str]) -> Result<String, String> {
        let cmd = self.command(args)?.argv;
        let [context, ns, "forward", pod, ports] = args else {
            return Err("expected forward POD LOCAL:REMOTE".into());
        };
        if !rustix::termios::isatty(std::io::stdin()) || !rustix::termios::isatty(std::io::stdout())
        {
            return Err("forwarding needs a foreground terminal".into());
        }
        let (local, remote) = ports.split_once(':').ok_or("missing port")?;
        eprintln!(
            "Requesting 127.0.0.1:{local} → {context}/{ns}/{pod}:{remote}. Ctrl+C stops it. Detaching leaves it running."
        );
        // Replace this CLI process. No daemon, proxy, shell or supervisor survives it.
        let mut job = Command::new(&cmd[0]);
        job.args(&cmd[1..]).stdin(Stdio::null());
        if std::env::var("MUSTER").as_deref() != Ok("1") {
            // Outside the multiplexer there is no terminal parser to contain client output.
            job.stdout(Stdio::null()).stderr(Stdio::null());
        }
        Err(format!("cannot start forwarding: {}", job.exec()))
    }

    fn follow(&self, args: &[&str]) -> Result<String, String> {
        let query = self.command(args)?;
        let mut child = Command::new(&query.argv[0])
            .args(&query.argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let result = (|| -> Result<(), String> {
            let mut reader =
                std::io::BufReader::new(child.stdout.take().ok_or("missing log output")?);
            let mut line = Vec::new();
            let mut out = std::io::stdout().lock();
            loop {
                line.clear();
                let n = reader
                    .by_ref()
                    .take(65537)
                    .read_until(b'\n', &mut line)
                    .map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                if n > 65536 {
                    return Err("log line exceeds 64 KiB".into());
                }
                out.write_all(clean(&line).as_bytes())
                    .and_then(|_| out.flush())
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        result?;
        if !status.success() {
            return Err(format!("log follow ended ({status})"));
        }
        Ok(String::new())
    }

    pub fn pick(&self, context: Option<&str>, action: Option<&str>) -> Result<String, String> {
        if !rustix::termios::isatty(std::io::stdin()) || !rustix::termios::isatty(std::io::stdout())
        {
            return Err("picker needs a terminal".into());
        }
        let route = self.via.unwrap_or("local");
        let text;
        let ctx = if let Some(ctx) = context {
            ctx
        } else {
            text = self
                .read(&["contexts"])
                .map_err(|e| format!("{route}: cannot list contexts. {e}"))?;
            let contexts: Vec<_> = text.lines().collect();
            if contexts.is_empty() {
                return Err(format!(
                    "{route}: no contexts found. Choose a kubeconfig in inventory.yaml or use --kubeconfig."
                ));
            }
            let Some(i) = table(&contexts, &format!("{route} · context"), true, false)? else {
                return Ok(String::new());
            };
            contexts[i]
        };
        if let Some(kind @ ("nodes" | "operators")) = action {
            return self
                .read(&[ctx, "default", kind])
                .map(|out| format!("{route} · {ctx} · {kind}\n{out}"));
        }
        let text = self
            .read(&[ctx, "default", "namespaces"])
            .map_err(|e| format!("{route} · {ctx}: cannot list namespaces. {e}"))?;
        let names: Vec<_> = text
            .lines()
            .skip(1)
            .filter_map(|s| s.split_whitespace().next())
            .collect();
        let Some(i) = table(&names, &format!("{route} · {ctx} · namespace"), true, false)? else {
            return Ok(String::new());
        };
        let ns = names[i];
        let title = format!("{route} · {ctx} / {ns}");
        let mut actions = vec![
            "pods",
            "nodes",
            "deployments",
            "events",
            "health",
            "metrics",
            "metrics pods",
            "diagnose",
        ];
        if self.client == "oc" {
            actions.push("operators");
        }
        let mut first = action.and_then(|a| actions.iter().position(|v| *v == a));
        while let Some(i) = match first.take() {
            Some(i) => Some(i),
            None => table(&actions, &title, true, false)?,
        } {
            let mut args = vec![ctx, ns];
            args.extend(actions[i].split_whitespace());
            // A failed read is shown; the picker stays open for another try.
            let (data, failed) = match self.read(&args) {
                Ok(data) => (data, false),
                Err(e) => (e, true),
            };
            let rows: Vec<_> = data.lines().collect();
            if rows.is_empty() {
                table(&["No results"], &title, false, false)?;
                continue;
            }
            if i != 0 || failed || rows.len() < 2 {
                table(&rows, &format!("{} · {title}", actions[i]), false, false)?;
                continue;
            }
            while let Some(j) = table(&rows[1..], &format!("Pods · {title}"), true, false)? {
                let pod = rows[j + 1]
                    .split_whitespace()
                    .next()
                    .ok_or("invalid pod row")?;
                let choices = ["describe", "logs", "previous"];
                while let Some(k) = table(&choices, &format!("{pod} · {title}"), true, false)? {
                    let data = self.read(&[ctx, ns, choices[k], pod]).unwrap_or_else(|e| e);
                    let data = if data.is_empty() { "No output" } else { &data };
                    table(
                        &data.lines().collect::<Vec<_>>(),
                        &format!("{} · {pod}", choices[k]),
                        false,
                        false,
                    )?;
                }
            }
        }
        Ok(String::new())
    }
}

/// Splits `[--via HOST] [--kubeconfig PATH] [oc|kubectl]` from what follows.
pub fn target<'a, 'b>(args: &'b [&'a str]) -> (Target<'a>, &'b [&'a str]) {
    let (via, args) = match args {
        ["--via", id, tail @ ..] => (Some(*id), tail),
        _ => (None, args),
    };
    let (config, args) = match args {
        ["--kubeconfig", path, tail @ ..] => (Some(*path), tail),
        _ => (None, args),
    };
    let (client, args) = match args {
        [c @ ("oc" | "kubectl"), tail @ ..] => (*c, tail),
        _ => ("kubectl", args),
    };
    (
        Target {
            client,
            via,
            config,
        },
        args,
    )
}

pub fn run(mode: &str, args: &[&str]) -> Result<String, String> {
    let (target, args) = target(args);
    match (mode, args) {
        ("pick", []) => target.pick(None, None),
        ("run", [_, _, "forward", ..]) => target.forward(args),
        ("run", [_, _, "follow", ..]) => target.follow(args),
        ("run", _) => target.read(args),
        _ => Err("expected kube pick [--via CLUSTER/HOST] [--kubeconfig PATH] [oc|kubectl]".into()),
    }
}

#[test]
fn untrusted_cluster_output() {
    assert_eq!(clean(b"ok\x1b]52;a;bad\x07\n"), "ok]52;a;bad\n");
    for path in ["a;id", "a b", "../secret", "$(id)"] {
        assert!(run("run", &["--kubeconfig", path, "oc", "contexts"]).is_err());
    }
}

/// How urgent a row is, most urgent first. `None` leaves it out; unknown formats stay visible.
pub fn rank(kind: &str, line: &str) -> Option<u8> {
    let fields: Vec<_> = line.split_whitespace().collect();
    match (kind, fields.as_slice()) {
        ("nodes", [_, status, ..]) => Some(match status.split_once(',') {
            _ if *status == "Ready" => 2,
            Some(("Ready", _)) => 1,
            _ => 0,
        }),
        ("pods", [_, _, "Completed" | "Succeeded", ..]) => None,
        ("pods", [_, ready, "Running", restarts, ..]) => {
            if !ready.split_once('/').is_some_and(|(a, b)| a == b) {
                Some(0)
            } else {
                (*restarts != "0").then_some(1)
            }
        }
        ("deployments", _) => Some(match replicas(line).map(|r| r.state) {
            Some(Rollout::Healthy) => 2,
            Some(Rollout::Updating) => 1,
            _ => 0,
        }),
        ("operators", _) => {
            let is = |v: &&&str| matches!(**v, "True" | "False" | "Unknown");
            let flags: Vec<_> = fields.iter().filter(is).take(3).copied().collect();
            Some(match flags.as_slice() {
                ["True", "False", "False"] => 2,
                ["True", "True", "False"] => 1,
                _ => 0,
            })
        }
        ("csrs", _) => line.contains("Pending").then_some(1),
        ("warnings", _) => Some(1),
        _ => Some(0),
    }
}

/// The header, then the most urgent rows, then what was left out.
fn section(kind: &str, data: &str) -> String {
    let mut rows = data.lines().filter(|line| !line.trim().is_empty());
    let mut out = String::new();
    if let Some(header) = rows.next() {
        out.push_str(&format!("{header}\n"));
    }
    let mut ranked: Vec<_> = rows
        .filter_map(|line| Some((rank(kind, line)?, line)))
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    for (_, line) in ranked.iter().take(SHOWN) {
        out.push_str(&format!("{line}\n"));
    }
    let failing = |rows: &[(u8, &str)]| rows.iter().filter(|(rank, _)| *rank == 0).count();
    out.push_str(&format!(
        "{} rows, {} failing",
        ranked.len(),
        failing(&ranked)
    ));
    if let Some(rest) = ranked.get(SHOWN..).filter(|r| !r.is_empty()) {
        out.push_str(&format!(
            ". {} not shown, {} of them failing",
            rest.len(),
            failing(rest)
        ));
    }
    out.push('\n');
    out
}

#[test]
fn ns_32_failures_come_before_the_row_limit() {
    for (kind, line, want) in [
        ("pods", "api 1/1 Running 0 2h", None),
        ("pods", "job 0/1 Completed 0 2h", None),
        ("pods", "api 1/1 Running 3 (5m ago) 2h", Some(1)),
        ("pods", "api 0/1 Running 0 2h", Some(0)),
        ("pods", "api 0/1 CrashLoopBackOff 3 2h", Some(0)),
        ("nodes", "a Ready worker 2d", Some(2)),
        ("nodes", "a Ready,SchedulingDisabled worker 2d", Some(1)),
        ("nodes", "a NotReady worker 2d", Some(0)),
        ("deployments", "api 1/1 0 0 12m", Some(0)),
        ("deployments", "api 3/3 1 3 12m", Some(1)),
        ("deployments", "api 0/0 0 0 12m", Some(2)),
        ("operators", "dns 4.16 True False False 9d", Some(2)),
        ("operators", "dns True True False 9d", Some(1)),
        ("operators", "dns 4.16 True False True 9d", Some(0)),
        ("operators", "dns 4.16 False False False 9d", Some(0)),
        ("csrs", "example Pending", Some(1)),
        ("csrs", "example Approved,Issued", None),
        ("deployments", "something new", Some(0)),
    ] {
        assert_eq!(rank(kind, line), want, "{kind}: {line}");
    }
    let mut table = "NAME READY UP-TO-DATE AVAILABLE AGE\n".to_string();
    for i in 0..60 {
        table.push_str(&format!("ok-{i} 1/1 1 1 1h\n"));
    }
    table.push_str("late 1/1 0 0 1h\n");
    let text = section("deployments", &table);
    assert_eq!(text.lines().nth(1), Some("late 1/1 0 0 1h"));
    assert!(
        text.ends_with("61 rows, 1 failing. 11 not shown, 0 of them failing\n"),
        "{text}"
    );
    let bad = format!("NAME\n{}", "x 0/1 Error 0 1h\n".repeat(70));
    assert!(section("pods", &bad).contains("20 not shown, 20 of them failing"));
}
