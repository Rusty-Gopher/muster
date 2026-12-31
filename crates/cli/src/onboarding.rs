//! Guided setup uses the same restricted parsers and client routes as the sidebar.
use crate::{
    cluster::Target,
    runbook,
    trust::{self, prompt},
};
use muster_server::{
    config::{self, Config},
    inventory,
};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

type Answer = Result<String, String>;
const INV: &str = "inventory.yaml";
const BOOK: &str = "runbooks.yaml";
const CFG: &str = "config.toml";
const FILES: [&str; 4] = [CFG, INV, BOOK, "fleet.visible"];
const HEADER: &str = "version: 1\nclusters:\n";

fn path(name: &str) -> Result<PathBuf, String> {
    Ok(inventory::path()?.with_file_name(name))
}
fn err(e: std::io::Error) -> String {
    e.to_string()
}
fn read(p: &Path) -> Result<Option<String>, String> {
    if p.is_symlink() {
        return Err(format!("Use a regular file at {}", p.display()));
    }
    config::read_own_or_missing(p, rustix::process::getuid().as_raw())
}
fn existing(name: &str) -> Result<Option<String>, String> {
    read(&path(name)?)
}
fn validate(name: &str, text: &str) -> Answer {
    if text.len() as u64 > config::MAX_OWN_FILE {
        return Err("File exceeds 1 MiB".into());
    }
    match name {
        INV => {
            let (hosts, local) = inventory::parse_all(text)?;
            let kube = hosts
                .values()
                .filter(|m| m.kubernetes.is_some())
                .map(|m| &m.cluster)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                + local.len();
            Ok(format!(
                "{} SSH hosts, {kube} Kubernetes clusters",
                hosts.len()
            ))
        }
        CFG => Config::parse(text).map(|_| "valid".into()),
        BOOK => runbook::validate(text).map(|n| format!("{n} runbooks")),
        _ => Ok(text.trim().to_owned()),
    }
}
fn backup(files: &[&str]) -> Answer {
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = path("backups")?.join(id.to_string());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(err)?;
    for name in files {
        if let Some(data) = existing(name)? {
            config::replace_private(&dir.join(name), &data).map_err(err)?;
        }
    }
    Ok(format!("Backup saved in {}", dir.display()))
}
fn save(name: &str, before: Option<&str>, text: Option<&str>) -> Answer {
    let file = path(name)?;
    if let Some(s) = text {
        validate(name, s)?;
    }
    let dir = file.parent().ok_or("Missing directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(err)?;
    let lock = fs::File::open(dir).map_err(err)?;
    lock.lock().map_err(err)?;
    if existing(name)?.as_deref() != before {
        return Err("File changed during setup. Reopen it and try again.".into());
    }
    if before == text {
        return Ok("No changes".into());
    }
    if before.is_some() {
        println!("{}", backup(&[name])?);
    }
    if let Some(s) = text {
        config::replace_private(&file, s).map_err(err)?;
    } else {
        fs::remove_file(&file).map_err(err)?;
    }
    Ok(format!(
        "Updated {}. Press Ctrl+B then R to reload.",
        file.display()
    ))
}
fn editor(name: &str, text: &str) -> Answer {
    let tmp = path(&format!(".edit-{}-{name}", std::process::id()))?;
    config::replace_private(&tmp, text).map_err(err)?;
    let result = (|| {
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| "vi".into());
        let mut words = editor.split_whitespace();
        if !Command::new(words.next().ok_or("Empty editor")?)
            .args(words)
            .arg(&tmp)
            .status()
            .map_err(err)?
            .success()
        {
            return Err("Editor cancelled".into());
        }
        read(&tmp)?.ok_or("Draft missing".into())
    })();
    let _ = fs::remove_file(tmp);
    result
}
fn edit(name: &str) -> Answer {
    let old = existing(name)?;
    let new = editor(
        name,
        old.as_deref()
            .unwrap_or(if name == INV { HEADER } else { "" }),
    )?;
    save(name, old.as_deref(), Some(&new))
}
fn import(name: &str, src: &str) -> Answer {
    let data = read(Path::new(src))?.ok_or("Source file not found")?;
    let old = existing(name)?;
    println!("{} · {}", path(name)?.display(), validate(name, &data)?);
    if old.is_some()
        && prompt("Replace the entire file after backup? Type replace to continue")? != "replace"
    {
        return Ok("Cancelled".into());
    }
    save(name, old.as_deref(), Some(&data))
}
fn ask(label: &str, default: &str) -> Answer {
    let s = prompt(label)?;
    if s.contains('#') || s.chars().any(char::is_control) {
        return Err("Use plain text without # or control characters".into());
    }
    Ok(if s.is_empty() { default.to_owned() } else { s })
}
fn field(out: &mut String, n: usize, key: &str, v: &str) {
    if !v.is_empty() {
        out.push_str(&format!("{:n$}{key}: {v}\n", ""))
    }
}
fn kube(hosts: &[String], import_context: bool) -> Answer {
    let client = ask("Client [kubectl] or oc", "kubectl")?;
    if !matches!(client.as_str(), "oc" | "kubectl") {
        return Err("Choose oc or kubectl".into());
    }
    let mut out = format!("    kubernetes:\n      client: {client}\n");
    if !hosts.is_empty() {
        println!("SSH hosts · {}", hosts.join(", "));
        let via = ask("Run on host [Enter for local]", "")?;
        if !via.is_empty() && !hosts.contains(&via) {
            return Err("Choose a listed SSH host".into());
        }
        field(&mut out, 6, "via", &via);
    }
    let file = ask(
        "Trusted kubeconfig on that machine [absolute path or Enter for default]",
        "",
    )?;
    field(&mut out, 6, "kubeconfig", &file);
    if import_context {
        let list = Target {
            client: &client,
            via: None,
            config: (!file.is_empty()).then_some(file.as_str()),
        }
        .snapshot(&["contexts"])?;
        let rows: Vec<_> = list.lines().filter(|l| !l.is_empty()).collect();
        if rows.is_empty() {
            return Err("No contexts in this kubeconfig".into());
        }
        let i =
            muster_client::view::table(&rows, "Choose context", true, false)?.ok_or("Cancelled")?;
        field(&mut out, 6, "context", rows[i]);
    } else {
        field(
            &mut out,
            6,
            "context",
            &ask("Context [Enter to choose when connecting]", "")?,
        )
    }
    Ok(out)
}
fn aliases() -> Result<Vec<String>, String> {
    let file = PathBuf::from(std::env::var_os("HOME").ok_or("Missing HOME")?).join(".ssh/config");
    let choices = muster_server::ssh::hosts_in(&file);
    if choices.is_empty() {
        return Err("No literal Host aliases in ~/.ssh/config".into());
    }
    println!("Literal SSH aliases · {}", choices.join(", "));
    let selected = ask("Aliases to import, separated by spaces", "")?;
    selected
        .split_whitespace()
        .map(|s| {
            if choices.iter().any(|name| name == s) {
                Ok(s.to_owned())
            } else {
                Err("Choose a literal Host alias".into())
            }
        })
        .collect()
}
fn add() -> Answer {
    println!(
        "Add cluster · {}\n1  SSH hosts\n2  Kubernetes / OpenShift\n3  SSH + Kubernetes\n4  Import inventory file\n5  Import SSH aliases\n6  Import kubeconfig context",
        path(INV)?.display()
    );
    let mode = ask("Choose 1–6, Enter cancels", "")?;
    if mode == "4" {
        return import(INV, &prompt("Path to inventory.yaml")?);
    }
    if mode.is_empty() {
        return Ok("Cancelled".into());
    }
    if !matches!(mode.as_str(), "1" | "2" | "3" | "5" | "6") {
        return Err("Choose 1–6".into());
    }
    let old = existing(INV)?;
    let name = ask("Cluster name (lowercase, digits, - or _)", "")?;
    if !muster_proto::valid_name(&name) || name.starts_with('-') {
        return Err("Invalid cluster name".into());
    }
    if let Some(data) = &old {
        inventory::parse_all(data)?;
        if section(data, &name).is_ok() {
            return Err(format!(
                "Cluster {name} already exists. Run muster cluster edit {name}."
            ));
        }
    }
    let mut block = format!("  {name}:\n");
    let mut names = vec![];
    let mut hosts = String::new();
    if matches!(mode.as_str(), "1" | "3" | "5") {
        for (key, label) in [
            ("environment", "Environment [optional]"),
            ("site", "Site [optional]"),
            ("jump_host", "Jump host [optional user@host:port]"),
            ("user", "Default SSH user [optional]"),
        ] {
            field(&mut block, 4, key, &ask(label, "")?);
        }
        hosts.push_str("    hosts:\n");
        let imported = if mode == "5" { aliases()? } else { vec![] };
        loop {
            let (id, addr, role, user, port) = if mode == "5" {
                let Some(alias) = imported.get(names.len()) else {
                    break;
                };
                (
                    alias.to_lowercase().replace('.', "-"),
                    alias.clone(),
                    "server".into(),
                    String::new(),
                    String::new(),
                )
            } else {
                let id = ask("Host name [Enter to finish]", "")?;
                if id.is_empty() {
                    break;
                }
                let addr = ask("Address [host name]", &id)?;
                (
                    id,
                    addr,
                    ask("Role [server]", "server")?,
                    ask("SSH user [inherit]", "")?,
                    ask("SSH port [default]", "")?,
                )
            };
            hosts.push_str(&format!("      {id}:\n        machine: {id}\n        address: {addr}\n        role: {role}\n"));
            field(&mut hosts, 8, "user", &user);
            field(&mut hosts, 8, "port", &port);
            names.push(id);
        }
        if names.is_empty() {
            return Err("Add at least one SSH host".into());
        }
    }
    if matches!(mode.as_str(), "2" | "3" | "6") {
        block += &kube(&names, mode == "6")?;
    }
    block += &hosts;
    let data = format!("{}\n{block}", old.as_deref().unwrap_or(HEADER).trim_end());
    validate(INV, &data)?;
    println!("{block}");
    match prompt("[s] Save   [t] Save and test connections   Enter cancel")?.as_str() {
        "s" => save(INV, old.as_deref(), Some(&data)),
        "t" => {
            println!("{}", save(INV, old.as_deref(), Some(&data))?);
            test(&name)
        }
        _ => Ok("Cancelled".into()),
    }
}

// Locate a validated top-level cluster without serializing unrelated comments or defaults.
fn section<'a>(s: &'a str, id: &str) -> Result<(&'a str, &'a str, &'a str), String> {
    let mut start = None;
    let mut offset = 0;
    for line in s.split_inclusive('\n') {
        let key = line.split('#').next().unwrap_or("").trim_end();
        if key.starts_with("  ") && !key.starts_with("   ") {
            if let Some(i) = start {
                return Ok((&s[..i], &s[i..offset], &s[offset..]));
            }
            if key == format!("  {id}:") {
                start = Some(offset)
            }
        }
        offset += line.len();
    }
    let i = start.ok_or("Unknown cluster")?;
    Ok((&s[..i], &s[i..], ""))
}
pub fn configure(id: &str) -> Answer {
    change("kube", id)
}
fn change(mode: &str, id: &str) -> Answer {
    let old = existing(INV)?.ok_or("Run muster setup first")?;
    let (inv, local) = inventory::parse_all(&old)?;
    let (prefix, block, suffix) = section(&old, id)?;
    let updated = match mode {
        "remove" => {
            if prompt(&format!(
                "Remove this cluster from inventory only. Type {id} to confirm"
            ))? != id
            {
                return Ok("Cancelled".into());
            }
            if !inv.values().any(|m| m.cluster != id) && !local.keys().any(|v| v != id) {
                return save(INV, Some(&old), None);
            }
            String::new()
        }
        "edit" => {
            let edited = editor(INV, block)?;
            let (hosts, clusters) = inventory::parse_all(&format!("{HEADER}{edited}"))?;
            if hosts.values().any(|m| m.cluster != id) || clusters.keys().any(|v| v != id) {
                return Err("Keep the cluster name when editing".into());
            }
            edited
        }
        "kube" => {
            let names = inv
                .values()
                .filter(|m| m.cluster == id)
                .map(|m| m.name.clone())
                .collect::<Vec<_>>();
            println!(
                "Current cluster\n{}Enter replacement Kubernetes settings.",
                block
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n')
                    .collect::<String>()
            );
            let settings = kube(&names, false)?;
            let mut out = String::new();
            let mut skip = false;
            for line in block.lines() {
                let key = line.split('#').next().unwrap_or("").trim_end();
                if key.starts_with("    ") && !key.starts_with("     ") {
                    skip = key == "    kubernetes:";
                    if key == "    hosts:" {
                        out += &settings
                    }
                }
                if !skip || key.is_empty() {
                    out += line;
                    out.push('\n')
                }
            }
            if names.is_empty() {
                out += &settings
            }
            println!("{out}");
            if prompt("Type s to save")? != "s" {
                return Ok("Cancelled".into());
            }
            out
        }
        _ => return Err("Use cluster edit, remove or kube NAME".into()),
    };
    save(
        INV,
        Some(&old),
        Some(&format!("{prefix}{updated}\n{suffix}")),
    )
}
pub fn test(id: &str) -> Answer {
    let (inv, local) = inventory::load_all()?;
    let machine = inv.values().find(|m| m.cluster == id);
    if machine.is_none() && !local.contains_key(id) {
        return Err("Unknown cluster".into());
    }
    let ssh = if machine.is_some() {
        trust::health_all(id, "8").map(|_| ())
    } else {
        Ok(())
    };
    let k = local
        .get(id)
        .or_else(|| machine.and_then(|m| m.kubernetes.as_ref()));
    if let Some(k) = k {
        let target = Target {
            client: &k.client,
            via: k.via.as_deref(),
            config: k.kubeconfig.as_deref(),
        };
        let ctx;
        let context = if let Some(c) = &k.context {
            c
        } else {
            let list = target.snapshot(&["contexts"])?;
            println!("Available contexts\n{list}");
            ctx = ask("Context to test", "")?;
            if !list.lines().any(|c| c == ctx) {
                return Err("Select a listed context".into());
            }
            &ctx
        };
        let ns = target.snapshot(&[context, "default", "namespaces"])?;
        println!(
            "Kubernetes · {context} · {} namespaces",
            ns.lines().skip(1).count()
        );
    } else {
        println!("SSH only. Run muster cluster kube {id} to add Kubernetes.")
    }
    ssh?;
    Ok("Connection checks passed".into())
}
pub fn add_book(scope: Option<&str>) -> Answer {
    let old = existing(BOOK)?;
    let name = if let Some(cluster) = scope {
        println!("No runbooks for {cluster}.");
        match prompt("[a] Add runbook   [i] Import file   Enter cancel")?.as_str() {
            "a" => format!("{cluster}/{}", ask("Runbook name", "")?),
            "i" => return import(BOOK, &prompt("Path to runbooks.yaml")?),
            _ => return Ok("Cancelled".into()),
        }
    } else {
        ask("Runbook name (cluster/name)", "")?
    };
    let command = ask("Local command with absolute executable path (no shell)", "")?;
    let text = format!(
        "{}\n{name}: {command}\n",
        old.as_deref().unwrap_or("").trim_end()
    );
    save(BOOK, old.as_deref(), Some(&text))
}
fn status() -> Answer {
    let mut lines = vec![format!(
        "Muster {} · Ctrl+B a opens fleets · Ctrl+B F toggles clusters",
        crate::version()
    )];
    if let Ok(v) = std::env::var("MUSTER_SERVER_VERSION")
        && v.bytes().all(|c| c.is_ascii_digit() || c == b'.')
    {
        lines.push(format!("Session server {v}"));
    }
    for name in FILES {
        let value = match existing(name) {
            Ok(None) => {
                if name == CFG || name == "fleet.visible" {
                    "defaults".into()
                } else {
                    "not configured".into()
                }
            }
            Ok(Some(s)) => validate(name, &s).unwrap_or_else(|e| format!("Invalid · {e}")),
            Err(e) => e,
        };
        lines.push(format!("{} · {value}", path(name)?.display()));
    }
    Ok(lines.join("\n"))
}
fn settings() -> Answer {
    println!("{}", status()?);
    match prompt("[e] Preferences   [i] Inventory   [r] Runbooks   [b] Backup   Enter close")?
        .as_str()
    {
        "e" => edit(CFG),
        "i" => edit(INV),
        "r" => edit(BOOK),
        "b" => backup(&FILES),
        _ => Ok(String::new()),
    }
}
pub fn pane(action: &str) -> Answer {
    let result = match action {
        "+ Add cluster" => add(),
        "Import inventory" => import(INV, &prompt("Path to inventory.yaml")?),
        "Settings" => settings(),
        _ => Err("Unknown setup action".into()),
    };
    println!("{}", result.unwrap_or_else(|e| format!("Setup · {e}")));
    prompt("Enter to close")?;
    Ok(String::new())
}
pub fn run(args: &[&str]) -> Answer {
    match args {
        ["setup"] | ["cluster", "add"] => add(),
        ["cluster", "test", id] => test(id),
        ["cluster", mode, id] => change(mode, id),
        ["config", "status"] | ["config"] => status(),
        ["config", "path"] => Ok(path(CFG)?.display().to_string()),
        ["config", "backup"] => backup(&FILES),
        ["inventory", "path"] => Ok(path(INV)?.display().to_string()),
        ["inventory" | "runbook", "import", file] => {
            import(if args[0] == "inventory" { INV } else { BOOK }, file)
        }
        [kind, "edit"] => edit(match *kind {
            "runbook" => BOOK,
            "inventory" => INV,
            _ => CFG,
        }),
        ["runbook", "add"] => add_book(None),
        ["runbook", "init"] if existing(BOOK)?.is_some() => {
            Err("Runbooks already exist. Use muster runbook add or muster runbook edit.".into())
        }
        ["runbook", "init"] => save(
            BOOK,
            None,
            Some("# scope/name: /absolute/program arguments\nlocal/disk: /usr/bin/df -h\n"),
        ),
        _ => Err("Use muster setup, config status, cluster add or --help".into()),
    }
}
