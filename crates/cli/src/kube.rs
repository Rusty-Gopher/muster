//! Offline command planning. External clients own authentication and context.
const USAGE: &str = "kube [oc|kubectl] CONTEXT NAMESPACE nodes|namespaces|pods|deployments|events|rollout DEPLOYMENT|warnings|operators|csrs|health|metrics|describe POD|logs POD [CONTAINER]|previous POD [CONTAINER]|follow POD [CONTAINER]|forward POD LOCAL:REMOTE";

fn token(s: &str, extra: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c) || extra.contains(c))
}
/// The reads behind `diagnose`, in the order they run.
pub fn diagnosis(client: &str) -> &'static [&'static str] {
    const ALL: &[&str] = &[
        "nodes",
        "pods",
        "deployments",
        "warnings",
        "csrs",
        "operators",
    ];
    if client == "oc" {
        ALL
    } else {
        &ALL[..ALL.len() - 1]
    }
}

/// What `kube plan` prints: the exact commands, without starting any of them.
pub fn preview(args: &[&str]) -> Result<String, String> {
    let (client, rest) = match args {
        [c @ ("oc" | "kubectl"), tail @ ..] => (*c, tail),
        _ => ("kubectl", args),
    };
    let [context, ns, "diagnose"] = rest else {
        return plan(args).map(|v| v.join(" "));
    };
    let lines = diagnosis(client)
        .iter()
        .map(|kind| plan(&[client, context, ns, kind]).map(|v| v.join(" ")));
    Ok(lines.collect::<Result<Vec<_>, _>>()?.join("\n"))
}

pub fn plan(args: &[&str]) -> Result<Vec<String>, String> {
    let (client, args) = match args {
        [c @ ("oc" | "kubectl"), tail @ ..] => (*c, tail),
        _ => ("kubectl", args),
    };
    let mut argv = vec![client.to_owned()];
    if args == ["contexts"] {
        argv.extend(["config", "get-contexts", "-o", "name"].map(String::from));
        return Ok(argv);
    }
    let [context, ns, action @ ..] = args else {
        return Err(USAGE.into());
    };
    if !token(context, "_:@/") || !token(ns, "") || ns.len() > 63 {
        return Err("invalid context or namespace".into());
    }
    argv.extend([format!("--context={context}"), format!("--namespace={ns}")]);
    if !matches!(action, ["forward", ..] | ["follow", ..]) {
        argv.push("--request-timeout=12s".into());
    }
    let (action, plain) = match action {
        [
            a @ ("nodes" | "pods" | "deployments" | "metrics"),
            "--no-headers",
        ] => (std::slice::from_ref(a), true),
        _ => (action, false),
    };
    let cmd = match action {
        [kind @ ("nodes" | "namespaces" | "pods" | "deployments" | "events")] => {
            vec!["get", *kind, "-o", "wide"]
        }
        ["describe", pod] if token(pod, "") => vec!["describe", "pod", *pod],
        [mode @ ("logs" | "previous" | "follow"), pod, rest @ ..]
            if token(pod, "") && rest.len() <= 1 && rest.iter().all(|s| token(s, "")) =>
        {
            let mut v = vec!["logs", *pod, "--tail=200"];
            if let Some(c) = rest.first() {
                v.extend(["-c", *c])
            }
            if *mode == "previous" {
                v.push("--previous")
            }
            if *mode == "follow" {
                v.push("--follow")
            }
            v
        }
        ["metrics"] if client == "oc" => vec!["adm", "top", "nodes"],
        ["metrics", "pods"] if client == "oc" => vec!["adm", "top", "pods"],
        ["metrics"] => vec!["top", "nodes"],
        ["metrics", "pods"] => vec!["top", "pods"],
        ["rollout", name] if token(name, "") => {
            vec!["rollout", "status", "deployment", *name, "--watch=false"]
        }
        ["warnings"] => vec!["get", "events", "--field-selector=type=Warning"],
        ["operators"] if client == "oc" => vec!["get", "clusteroperators"],
        ["csrs"] => vec!["get", "csr"],
        ["health"] => vec!["get", "nodes", "--no-headers"],
        ["forward", pod, ports] if token(pod, "") => {
            let valid = |p: &str| {
                p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0)
            };
            if !ports
                .split_once(':')
                .is_some_and(|(l, r)| valid(l) && valid(r))
            {
                return Err("expected LOCAL:REMOTE ports 1..65535".into());
            }
            vec!["port-forward", "--address=127.0.0.1", *pod, *ports]
        }
        _ => return Err(USAGE.into()),
    };
    argv.extend(cmd.into_iter().map(String::from));
    if plain {
        argv.push("--no-headers".into())
    }
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_context_and_namespace() {
        let args = plan(&["oc", "admin@dev/lab", "web", "previous", "p1", "app"]).unwrap();
        assert_eq!(
            args,
            [
                "oc",
                "--context=admin@dev/lab",
                "--namespace=web",
                "--request-timeout=12s",
                "logs",
                "p1",
                "--tail=200",
                "-c",
                "app",
                "--previous"
            ]
        );
        assert!(plan(&["dev", "web", "delete", "pods"]).is_err());
        assert!(plan(&["dev", "web", "logs", "-f"]).is_err());
        assert!(plan(&["a;id", "web", "nodes"]).is_err());
    }
    #[test]
    fn openshift_top() {
        assert!(plan(&["oc", "dev", "web", "metrics"]).unwrap().ends_with(&[
            "adm".into(),
            "top".into(),
            "nodes".into()
        ]));
    }
    #[test]
    fn loopback_only() {
        for p in ["0:80", "80:65536", "0.0.0.0:80:80", "80:80;id"] {
            assert!(plan(&["dev", "web", "forward", "app", p]).is_err())
        }
        assert!(
            plan(&["dev", "web", "forward", "app", "8888:80"])
                .unwrap()
                .contains(&"--address=127.0.0.1".into())
        );
    }
}

#[test]
fn diagnostics_are_scoped() {
    let args = plan(&["kubectl", "demo", "apps", "rollout", "api"]).unwrap();
    assert!(
        args.ends_with(
            &["rollout", "status", "deployment", "api", "--watch=false"].map(String::from)
        )
    );
    assert!(plan(&["oc", "demo", "apps", "rollout", "--help"]).is_err());
    assert!(plan(&["kubectl", "demo", "apps", "operators"]).is_err());
}
