use muster_server::inventory;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub fn run(session: &str, args: &[&str]) -> Result<String, String> {
    if args == ["inventory", "init"] {
        let path = inventory::path()?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path.parent().ok_or("no config directory")?)
            .map_err(|e| e.to_string())?;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .and_then(|mut file| {
                file.write_all(include_bytes!("../../../examples/inventory.example.yaml"))
            })
            .map_err(|e| e.to_string())?;
        return Ok(
            "Created inventory.yaml with fictional hosts. Edit it and reload with Ctrl+B R.".into(),
        );
    }
    let inventory = inventory::load()?;
    if inventory.is_empty() {
        return Err("no inventory, run muster inventory init".into());
    }
    let usage = "expected inventory init|validate|list|show NAME, fleet list|open CLUSTER, or ssh CLUSTER/HOST";
    match args {
        ["inventory", "validate"] => Ok(format!("Valid inventory ({} hosts)", inventory.len())),
        ["inventory", "show", _] | ["inventory" | "fleet", "list"] | ["fleet"] => {
            let mut rows = Vec::new();
            for (id, m) in inventory {
                if args.len() == 3 && args[2] != m.cluster && args[2] != id {
                    continue;
                }
                rows.push(m.details().join(" | "));
            }
            if rows.is_empty() {
                return Err("no matching hosts".into());
            }
            Ok(rows.join("\n"))
        }
        ["ssh", id] if inventory.contains_key(*id) => {
            let m = &inventory[*id];
            launch(session, &m.cluster, "tabs", &[id])
        }
        ["fleet", "open", cluster, options @ ..] if muster_proto::valid_name(cluster) => {
            let (mut role, mut layout) = ("", "tabs");
            for pair in options.chunks(2) {
                match pair {
                    ["--role", r] => role = r,
                    ["--layout", l] => layout = l,
                    _ => {
                        return Err(
                            "expected --role NAME or --layout tabs|grid|horizontal|vertical".into(),
                        );
                    }
                }
            }
            let ids = inventory
                .iter()
                .filter(|(_, m)| m.cluster == *cluster && (role.is_empty() || m.role == role))
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>();
            launch(session, cluster, layout, &ids)
        }
        _ => Err(usage.into()),
    }
}

// Reuse the owner-checked workspace loader and the existing Open protocol.
// The temporary manifest contains qualified labels only, never SSH arguments.
fn launch(session: &str, cluster: &str, layout: &str, ids: &[&str]) -> Result<String, String> {
    use muster_server::config::{parse_workspace, quote};
    let names = ids.iter().map(|v| quote(v)).collect::<Vec<_>>().join(",");
    let text = format!(
        "name = {}\nlayout = {}\nfleet = [{names}]\n",
        quote(cluster),
        quote(layout)
    );
    parse_workspace(&text)?;
    open_once(session, "fleet", &text)
}

/// Hands the server one request in a private file that is removed afterwards.
pub fn open_once(session: &str, kind: &str, text: &str) -> Result<String, String> {
    let dir = inventory::path()?.with_file_name("workspaces");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let name = format!("{kind}-{}", std::process::id());
    let path = dir.join(format!("{name}.toml"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let result = file
        .write_all(text.as_bytes())
        .map_err(|e| e.to_string())
        .and_then(|_| super::open(session, &name));
    std::fs::remove_file(path)
        .map_err(|e| format!("cannot remove the temporary workspace file: {e}"))?;
    result
}
