//! Interactive, explicitly requested reads. Nothing in the server calls this module.
use crate::kube::plan;
use crate::trust::{ReadOnly, explain, read_only};
use muster_client::view::table;
use muster_server::inventory::Machine;
use std::io::{BufRead, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const LIMIT: u64 = 1024 * 1024;
struct Target<'a> {
    client: &'a str,
    via: Option<&'a str>,
    config: Option<&'a str>,
}

/// Keep it until the command has ended: the route's settings live as long as it does.
struct Query {
    argv: Vec<String>,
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

impl Target<'_> {
    fn command(&self, args: &[&str]) -> Result<Query, String> {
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
        for kind in [
            "nodes",
            "pods",
            "deployments",
            "warnings",
            "csrs",
            "operators",
        ] {
            if kind == "operators" && self.client != "oc" {
                continue;
            }
            report.push_str(&format!("\n-- {kind} --\n"));
            let query = [*ctx, *ns, kind];
            let data = match self.snapshot(&query) {
                Ok(data) => data,
                Err(e) => {
                    failures += 1;
                    report.push_str(&format!("Unavailable: {e}\n"));
                    continue;
                }
            };
            let mut rows = data.lines().filter(|line| !line.trim().is_empty());
            if let Some(header) = rows.next() {
                report.push_str(header);
                report.push('\n');
            }
            let mut count = 0;
            for row in rows.filter(|line| relevant(kind, line)) {
                if count < 50 {
                    report.push_str(row);
                    report.push('\n');
                }
                count += 1;
            }
            report.push_str(&format!("{count} matching rows (up to 50 shown)\n"));
        }
        if failures > 0 {
            return Err(format!(
                "Incomplete diagnostic report ({failures} failed queries)\n{report}"
            ));
        }
        Ok(report)
    }

    fn snapshot(&self, args: &[&str]) -> Result<String, String> {
        let query = self.command(args)?;
        let mut child = Command::new("/usr/bin/timeout")
            .args(["--foreground", "-k", "2", "20"])
            .args(&query.argv)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(if query.route.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start cluster query: {e}"))?;
        // Read only to name an SSH failure; the text itself is never shown.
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
            return Err(format!(
                "cluster query failed ({status}). Check context, access and client availability"
            ));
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

    fn pick(&self) -> Result<String, String> {
        if !rustix::termios::isatty(std::io::stdin()) || !rustix::termios::isatty(std::io::stdout())
        {
            return Err("picker needs a terminal".into());
        }
        let route = self.via.unwrap_or("local");
        let text = self.read(&["contexts"])?;
        let contexts: Vec<_> = text.lines().collect();
        let Some(i) = table(&contexts, &format!("{route} · context"), true, false)? else {
            return Ok(String::new());
        };
        let ctx = contexts[i];
        let text = self.read(&[ctx, "default", "namespaces"])?;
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
        let actions = [
            "pods",
            "nodes",
            "deployments",
            "events",
            "health",
            "metrics",
            "metrics pods",
            "diagnose",
        ];
        while let Some(i) = table(&actions, &title, true, false)? {
            let mut args = vec![ctx, ns];
            args.extend(actions[i].split_whitespace());
            let data = match self.read(&args) {
                Err(e) if actions[i] == "diagnose" => e,
                result => result?,
            };
            let rows: Vec<_> = data.lines().collect();
            if rows.is_empty() {
                table(&["No results"], &title, false, false)?;
                continue;
            }
            if i != 0 || rows.len() < 2 {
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

pub fn run(mode: &str, args: &[&str]) -> Result<String, String> {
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
    let target = Target {
        client,
        via,
        config,
    };
    match (mode, args) {
        ("pick", []) => target.pick(),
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

// Keep unknown formats visible. Deployment rows include READY, UP-TO-DATE and AVAILABLE.
fn relevant(kind: &str, line: &str) -> bool {
    let fields: Vec<_> = line.split_whitespace().take(6).collect();
    match (kind, fields.as_slice()) {
        ("pods", [_, ready, "Running", restarts, ..]) => {
            !ready.split_once('/').is_some_and(|(a, b)| a == b) || *restarts != "0"
        }
        ("pods", [_, _, "Completed", ..]) => false,
        ("csrs", _) => line.contains("Pending"),
        _ => true,
    }
}

#[test]
fn diagnostic_rows() {
    assert!(!relevant("pods", "api 1/1 Running 0 2h"));
    assert!(relevant("pods", "api 1/1 Running 3 2h"));
    assert!(relevant("pods", "api 0/1 CrashLoopBackOff 3 2h"));
    assert!(relevant("csrs", "example Pending"));
    assert!(!relevant("csrs", "example Approved,Issued"));
}
