//! The two cluster reads an incident workspace may start (NS-35, SR-21). Typed values, never a command.
use crate::config::{TabSpec, quote};
use toml::{Table, Value};

pub const MAX_HOSTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Health,
    Warnings,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Health, Kind::Warnings];

    pub fn action(self) -> &'static str {
        match self {
            Kind::Health => "health",
            Kind::Warnings => "warnings",
        }
    }

    pub fn parse(text: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.action() == text)
    }
}

/// Where the reads go. `via` is an inventory host, with its stamp from the preview.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub client: String,
    pub context: String,
    pub namespace: String,
    pub via: String,
    pub stamp: String,
    pub kubeconfig: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    kind: Kind,
    scope: Scope,
}

impl Read {
    /// The pane program checks every value again before it starts a client.
    pub(crate) fn program(&self) -> Vec<String> {
        let s = &self.scope;
        let mut out = vec!["/proc/self/exe".into(), "__snapshot".into()];
        out.push(self.kind.action().into());
        out.extend(s.fields().map(|(_, v)| v.clone()));
        out
    }
}

impl Scope {
    fn fields(&self) -> [(&'static str, &String); 6] {
        [
            ("client", &self.client),
            ("context", &self.context),
            ("namespace", &self.namespace),
            ("via", &self.via),
            ("stamp", &self.stamp),
            ("kubeconfig", &self.kubeconfig),
        ]
    }

    pub fn from_args(args: &[&str]) -> Option<Scope> {
        let [client, context, namespace, via, stamp, kubeconfig] = args else {
            return None;
        };
        Some(Scope {
            client: client.to_string(),
            context: context.to_string(),
            namespace: namespace.to_string(),
            via: via.to_string(),
            stamp: stamp.to_string(),
            kubeconfig: kubeconfig.to_string(),
        })
    }

    pub fn manifest(&self, hosts: &[String]) -> String {
        let mut out = String::from("[incident]\n");
        for (key, value) in self.fields() {
            out.push_str(&format!("{key} = {}\n", quote(value)));
        }
        let hosts: Vec<_> = hosts.iter().map(|h| quote(h)).collect();
        out.push_str(&format!("hosts = [{}]\n", hosts.join(", ")));
        out
    }
}

/// Reads what `Scope::manifest` wrote and nothing else.
pub fn parse(text: &str) -> Result<(String, Vec<TabSpec>), String> {
    let bad = || "invalid incident request".to_string();
    let table: Table = text.parse().map_err(|_| bad())?;
    let request = table
        .get("incident")
        .and_then(Value::as_table)
        .filter(|t| table.len() == 1 && t.len() == 7)
        .ok_or_else(bad)?;
    let mut values = Vec::new();
    for (key, _) in Scope::default().fields() {
        let value = request.get(key).and_then(Value::as_str).ok_or_else(bad)?;
        if value.len() > 512 || value.chars().any(char::is_control) {
            return Err(bad());
        }
        values.push(value);
    }
    let scope = Scope::from_args(&values).ok_or_else(bad)?;
    if !matches!(scope.client.as_str(), "oc" | "kubectl")
        || scope.context.is_empty()
        || scope.namespace.is_empty()
        || !(scope.via.is_empty() || crate::inventory::qualified(&scope.via))
    {
        return Err(bad());
    }
    let hosts = request
        .get("hosts")
        .and_then(Value::as_array)
        .filter(|h| h.len() <= MAX_HOSTS)
        .ok_or_else(bad)?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| crate::inventory::qualified(s))
                .map(String::from)
                .ok_or_else(bad)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let place = format!("{}/{}", scope.context, scope.namespace);
    let reads = Kind::ALL.map(|kind| TabSpec {
        name: Some(match kind {
            Kind::Health => format!("node health · {}", scope.context),
            Kind::Warnings => format!("warnings · {place}"),
        }),
        read: Some(Read {
            kind,
            scope: scope.clone(),
        }),
        ..TabSpec::default()
    });
    let mut first = crate::restore::split_hosts(reads.to_vec(), "horizontal");
    first.name = Some("diagnostics".into());
    let mut tabs = vec![first];
    if !hosts.is_empty() {
        let layout = if hosts.len() == 1 { "tabs" } else { "grid" };
        tabs.extend(crate::inventory::tabs(&hosts, layout)?);
    }
    Ok((format!("incident {place}"), tabs))
}

#[test]
fn ns_35_only_the_typed_request_is_accepted() {
    let scope = Scope {
        client: "oc".into(),
        context: "demo".into(),
        namespace: "apps".into(),
        ..Scope::default()
    };
    let good = scope.manifest(&["lab/a".into(), "lab/b".into()]);
    let (title, tabs) = parse(&good).unwrap();
    assert_eq!((title.as_str(), tabs.len()), ("incident demo/apps", 2));
    let panes = &tabs[0].saved.as_ref().unwrap().panes;
    let programs: Vec<_> = panes
        .iter()
        .map(|p| p.read.as_ref().unwrap().program())
        .collect();
    assert_eq!(programs[0][1..4], ["__snapshot", "health", "oc"]);
    assert_eq!(programs[1][1..4], ["__snapshot", "warnings", "oc"]);
    for text in [
        good.replace("\"oc\"", "\"sh\""),
        good.replace("hosts", "command"),
        good.replace("lab/a", "-oProxyCommand=x"),
        good.replace("\"demo\"", "\"\""),
        format!("{good}program = \"id\"\n"),
        format!("name = \"x\"\n{good}"),
        scope.manifest(&vec!["lab/a".to_string(); 17]),
    ] {
        assert!(parse(&text).is_err(), "{text}");
    }
    // The ordinary workspace grammar knows nothing of it.
    assert!(crate::config::parse_workspace(&good).is_err());
}
