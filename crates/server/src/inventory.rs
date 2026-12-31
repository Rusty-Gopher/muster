//! Inventory v1 accepts only indented mappings, plain identifiers and inline tag lists.
//! No alias expansion, implicit types, includes, executable fields or interpolation.
use crate::config::{Config, HostStyle, TabSpec, read_own_or_missing};
use crate::ssh;
use muster_proto::{Color, valid_name};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub type LocalClusters = BTreeMap<String, Kubernetes>;
pub type Inventory = BTreeMap<String, Machine>;
type Fields = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kubernetes {
    pub client: String,
    pub via: Option<String>,
    pub context: Option<String>,
    pub kubeconfig: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub kubernetes: Option<Kubernetes>,
    pub name: String,
    pub cluster: String,
    pub machine: String,
    pub role: String,
    pub environment: String,
    pub site: String,
    pub address: String,
    pub user: String,
    pub jump: String,
    pub port: Option<u16>,
    pub tags: String,
    pub style: HostStyle,
    search: String,
}

pub fn path() -> Result<PathBuf, String> {
    Ok(Config::path()
        .ok_or("no config directory")?
        .with_file_name("inventory.yaml"))
}
pub fn load() -> Result<Inventory, String> {
    Ok(load_all()?.0)
}
pub fn load_all() -> Result<(Inventory, LocalClusters), String> {
    let Some(text) = read_own_or_missing(&path()?, rustix::process::getuid().as_raw())? else {
        return Ok(Default::default());
    };
    parse_all(&text)
}
/// Changes when anything about the host, or about any host of the cluster, changes.
pub fn stamp(inventory: &Inventory, id: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    for (name, m) in inventory {
        if name == id || m.cluster == id {
            format!("{name} {m:?}").hash(&mut hash);
        }
    }
    format!("{:016x}", hash.finish())
}
pub fn qualified(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(c, n)| valid_name(c) && valid_name(n))
}
fn identifier(s: &str) -> bool {
    !s.contains('@') && ssh::valid_host(s)
}
fn port(s: &str) -> Option<u16> {
    s.parse().ok().filter(|n| *n != 0)
}
fn jump_ok(s: &str) -> bool {
    let (host, p) = s.split_once(':').map_or((s, None), |(h, p)| (h, Some(p)));
    ssh::valid_host(host) && p.is_none_or(|v| port(v).is_some())
}

impl Kubernetes {
    pub fn summary(&self) -> String {
        format!(
            "{} · {} · context {} · kubeconfig {}",
            self.client,
            self.via.as_deref().unwrap_or("local"),
            self.context.as_deref().unwrap_or("choose on connect"),
            self.kubeconfig.as_deref().unwrap_or("default")
        )
    }
}
fn parse_kube(cluster: &str, f: &Fields) -> Result<Option<Kubernetes>, String> {
    Ok(if f.contains_key("kubernetes") {
        let client = f.get("client").map(String::as_str).unwrap_or("oc");
        if !matches!(client, "oc" | "kubectl")
            || f.get("via").is_some_and(|v| !valid_name(v))
            || f.get("context").is_some_and(|v| {
                v.len() > 253
                    || !v.as_bytes()[0].is_ascii_alphanumeric()
                    || !v
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-:@/".contains(&b))
            })
            || f.get("kubeconfig").is_some_and(|v| {
                v.len() > 512
                    || !v.starts_with('/')
                    || v.split('/').any(|p| p == "..")
                    || !v
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
            })
        {
            return Err(format!("invalid kubernetes settings for {cluster}"));
        }
        Some(Kubernetes {
            client: client.into(),
            via: f.get("via").map(|v| format!("{cluster}/{v}")),
            context: f.get("context").cloned(),
            kubeconfig: f.get("kubeconfig").cloned(),
        })
    } else {
        None
    })
}
impl Machine {
    fn new(cluster: &str, name: &str, f: Fields) -> Result<Self, String> {
        let get = |key: &str| f.get(key).cloned().unwrap_or_default();
        let address = get("address");
        let user = get("user");
        let jump = get("jump_host");
        let environment = get("environment").to_ascii_lowercase();
        let machine = get("machine");
        let role = get("role");
        let site = get("site");
        if !identifier(&machine)
            || !identifier(&role)
            || (!identifier(&address) && address.parse::<std::net::Ipv6Addr>().is_err())
            || (!user.is_empty() && (!identifier(&user) || user.len() > 32))
            || (!jump.is_empty() && !jump_ok(&jump))
            || [&site, &environment]
                .iter()
                .any(|v| !v.is_empty() && !identifier(v))
        {
            return Err(format!("invalid inventory fields for {cluster}/{name}"));
        }
        let port = f
            .get("port")
            .map(|v| port(v).ok_or("invalid port"))
            .transpose()?;
        let tags = match f.get("tags") {
            None => String::new(),
            Some(v) => {
                let list = v
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'))
                    .ok_or("expected tags: [one, two]")?;
                let parts: Vec<_> = list.split(',').map(str::trim).collect();
                if !list.is_empty() && !parts.iter().all(|v| identifier(v)) {
                    return Err("invalid tags".into());
                }
                parts.join(" ")
            }
        };
        let production = matches!(environment.as_str(), "production" | "prod");
        let color = match f.get("color") {
            Some(v) => Color::Indexed(v.parse().map_err(|_| "color must be 0..255")?),
            None => Color::Indexed(match environment.as_str() {
                "production" | "prod" => 9,
                "staging" => 11,
                "development" | "dev" => 12,
                _ => 10,
            }),
        };
        let search = format!(
            "{cluster}/{name} {machine} {role} {address} {site} {environment} {tags} {user}"
        )
        .to_ascii_lowercase();
        let kubernetes = parse_kube(cluster, &f)?;
        Ok(Self {
            kubernetes,
            name: name.into(),
            cluster: cluster.into(),
            machine,
            role,
            environment,
            site,
            address,
            user,
            jump,
            port,
            tags,
            style: HostStyle {
                production,
                color: Some(color),
                clipboard: false,
            },
            search,
        })
    }
    pub fn matches(&self, q: &str) -> bool {
        q.to_ascii_lowercase()
            .split_whitespace()
            .all(|t| self.search.contains(t))
    }
    pub fn details(&self) -> Vec<String> {
        vec![
            format!("{}/{}  {}", self.cluster, self.name, self.machine),
            format!(
                "{}  {}  {}  {}",
                self.environment, self.site, self.role, self.tags
            ),
            format!(
                "Address: {}  User: {}  Port: {}",
                self.address,
                self.user,
                self.port.map_or("default".into(), |n| n.to_string())
            ),
            format!(
                "Jump: {}",
                if self.jump.is_empty() {
                    "SSH default"
                } else {
                    &self.jump
                }
            ),
        ]
    }
    pub fn command(&self, configured: &Option<String>) -> Option<Vec<String>> {
        let mut args = ssh::command(configured, "localhost")?;
        args.truncate(1);
        if !self.jump.is_empty() {
            args.extend(["-J".into(), self.jump.clone()])
        }
        if let Some(p) = self.port {
            args.extend(["-p".into(), p.to_string()])
        }
        let target = if self.user.is_empty() {
            self.address.clone()
        } else {
            format!("{}@{}", self.user, self.address)
        };
        args.extend(["--".into(), target]);
        Some(args)
    }
}

pub fn parse(text: &str) -> Result<Inventory, String> {
    Ok(parse_all(text)?.0)
}
pub fn parse_all(text: &str) -> Result<(Inventory, LocalClusters), String> {
    let mut defaults = BTreeMap::<String, Fields>::new();
    let mut entries = BTreeMap::<String, Fields>::new();
    let mut cluster = String::new();
    let mut host = String::new();
    let mut header = 0;
    let mut in_kube = false;
    for (i, line) in text.lines().enumerate() {
        let bad = || format!("inventory.yaml line {}: invalid or duplicate field", i + 1);
        if line.len() > 1024 || line.contains('\t') {
            return Err(bad());
        }
        let line = line.split_once('#').map_or(line, |(s, _)| s).trim_end();
        if line.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let (key, value) = line.trim_start().split_once(':').ok_or_else(bad)?;
        let value = value.trim();
        if indent <= 4 {
            in_kube = false;
        }
        match (indent, key, value) {
            (4, "kubernetes", "") => {
                let d = defaults
                    .get_mut(&cluster)
                    .filter(|d| !d.contains_key("hosts"))
                    .ok_or_else(bad)?;
                if d.insert("kubernetes".into(), String::new()).is_some() {
                    return Err(bad());
                }
                in_kube = true;
            }
            (6, k @ ("client" | "via" | "context" | "kubeconfig"), v)
                if in_kube && !v.is_empty() =>
            {
                if defaults
                    .get_mut(&cluster)
                    .ok_or_else(bad)?
                    .insert(k.into(), v.into())
                    .is_some()
                {
                    return Err(bad());
                }
            }
            (0, "version", "1") if header == 0 => header = 1,
            (0, "clusters", "") if header == 1 => header = 2,
            (2, c, "") if header == 2 && valid_name(c) && defaults.len() < 128 => {
                if defaults.insert(c.into(), Fields::new()).is_some() {
                    return Err(bad());
                }
                cluster = c.into();
                host.clear();
            }
            (4, "hosts", "") if !cluster.is_empty() => {
                if defaults
                    .get_mut(&cluster)
                    .ok_or_else(bad)?
                    .insert("hosts".into(), String::new())
                    .is_some()
                {
                    return Err(bad());
                }
            }
            (6, n, "")
                if valid_name(n)
                    && entries.len() < 500
                    && defaults
                        .get(&cluster)
                        .is_some_and(|d| d.contains_key("hosts")) =>
            {
                host = format!("{cluster}/{n}");
                if entries.insert(host.clone(), Fields::new()).is_some() {
                    return Err(bad());
                }
            }
            (4 | 8, k, v)
                if !v.is_empty()
                    && (matches!(
                        k,
                        "environment" | "site" | "user" | "jump_host" | "port" | "color"
                    ) || indent == 8
                        && matches!(k, "machine" | "role" | "address" | "tags")) =>
            {
                let fields = if indent == 4 {
                    host.clear();
                    defaults
                        .get_mut(&cluster)
                        .filter(|d| !d.contains_key("hosts"))
                } else {
                    entries.get_mut(&host)
                }
                .ok_or_else(bad)?;
                if fields.insert(k.into(), v.into()).is_some() {
                    return Err(bad());
                }
            }
            _ => return Err(bad()),
        }
    }
    let mut result = Inventory::new();
    let mut machines = BTreeSet::new();
    let mut used = BTreeSet::new();
    for (id, fields) in entries {
        let (c, n) = id.split_once('/').ok_or("invalid machine id")?;
        let mut f = defaults.get(c).ok_or("unknown cluster")?.clone();
        f.extend(fields);
        let m = Machine::new(c, n, f)?;
        if !machines.insert((c.to_owned(), m.machine.to_ascii_lowercase())) {
            return Err("duplicate machine in cluster".into());
        }
        used.insert(c.to_owned());
        result.insert(id, m);
    }
    let mut local = LocalClusters::new();
    for (name, fields) in &defaults {
        if !used.contains(name)
            && fields.contains_key("kubernetes")
            && !fields.contains_key("hosts")
            && !fields.contains_key("via")
        {
            if fields.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "kubernetes" | "context" | "client" | "kubeconfig"
                )
            }) {
                return Err(format!("SSH fields require hosts in {name}"));
            }
            local.insert(
                name.clone(),
                parse_kube(name, fields)?.ok_or("missing client")?,
            );
        }
    }
    if defaults.is_empty() || used.len() + local.len() != defaults.len() {
        return Err("inventory has an empty cluster or no machines".into());
    }
    for m in result.values() {
        if let Some(via) = m.kubernetes.as_ref().and_then(|k| k.via.as_ref())
            && !result.contains_key(via)
        {
            return Err(format!("unknown kubernetes host {via}"));
        }
    }
    Ok((result, local))
}

pub fn tabs(ids: &[String], layout: &str) -> Result<Vec<TabSpec>, String> {
    if ids.is_empty() || ids.len() > 64 || !ids.iter().all(|v| qualified(v) || ssh::valid_host(v)) {
        return Err("select 1..64 hosts".into());
    }
    let panes: Vec<_> = ids
        .iter()
        .map(|id| TabSpec {
            host: Some(id.clone()),
            ..Default::default()
        })
        .collect();
    if layout == "tabs" {
        return Ok(panes);
    }
    if panes.len() > 16 || !matches!(layout, "grid" | "horizontal" | "vertical") {
        return Err("use tabs or up to 16 hosts in grid, horizontal or vertical".into());
    }
    Ok(vec![crate::restore::split_hosts(panes, layout)])
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = include_str!("../../../examples/inventory.example.yaml");
    #[test]
    fn inventory_route() {
        let inv = parse(SAMPLE).unwrap();
        let h = &inv["demo-lab/master-2"];
        assert!(h.matches("VIP west master-2"));
        assert_eq!(
            &h.command(&None).unwrap()[1..],
            ["-J", "gateway.example.invalid", "--", "operator@192.0.2.13"]
        );
        assert_eq!(inv["demo-lab/provisioner"].user, "admin");
    }
    #[test]
    fn inventory_rejects_ambiguous_or_executable_values() {
        for (old, new) in [
            ("rack-a02", "rack-a01"),
            ("gateway.example.invalid", "-oProxyCommand=x"),
            ("operator", "a;id"),
            ("192.0.2.11", "-L"),
            ("role: worker", "password: secret"),
            ("worker-0:", "master-0:"),
            ("site: west", "site: west\n    site: east"),
        ] {
            assert!(parse(&SAMPLE.replace(old, new)).is_err(), "{new}");
        }
    }
}

#[test]
fn cluster_kubernetes_route() {
    let yaml = "version: 1\nclusters:\n  lab:\n    kubernetes:\n      client: oc\n      via: jump\n      kubeconfig: /etc/okd/config\n      context: admin@site/okd\n    hosts:\n      jump:\n        machine: gateway\n        address: example.invalid\n        role: management";
    let hosts = parse(yaml).unwrap();
    let k = hosts["lab/jump"].kubernetes.as_ref().unwrap();
    assert_eq!(k.via.as_deref(), Some("lab/jump"));
    for (from, to) in [
        ("via: jump", "via: unknown"),
        ("client: oc", "client: bash"),
        ("/etc/okd/config", "/etc/../config"),
        ("admin@site/okd", "bad;command"),
    ] {
        assert!(parse(&yaml.replace(from, to)).is_err());
    }
}

pub fn target_stamp(inv: &Inventory, local: &LocalClusters, id: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if let Some(k) = local.get(id) {
        let mut h = DefaultHasher::new();
        format!("{id} {k:?}").hash(&mut h);
        format!("local-{:016x}", h.finish())
    } else {
        stamp(inv, id)
    }
}
