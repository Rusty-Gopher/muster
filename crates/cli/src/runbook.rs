//! A deliberately small YAML subset. No shell, interpolation or includes.
use muster_server::{config::read_own, inventory};
use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};
use std::os::unix::process::CommandExt;

struct Entry<'a> {
    scope: &'a str,
    command: &'a str,
}

// scope/name: /absolute/program argument ...
fn parse(text: &str) -> Result<BTreeMap<&str, Entry<'_>>, String> {
    let mut entries = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let bad = || format!("invalid or duplicate runbook on line {}", i + 1);
        let (name, command) = line.split_once(": ").ok_or_else(bad)?;
        let (scope, label) = name.split_once('/').ok_or_else(bad)?;
        if ![scope, label]
            .iter()
            .all(|v| muster_proto::valid_name(v) && !v.starts_with('-'))
            || !command.starts_with('/')
            || command.len() > 1024
            || !command
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/ ._:=-,@%+".contains(&b))
            || command.contains(": ")
            || entries.len() >= 256
            || entries.insert(name, Entry { scope, command }).is_some()
        {
            return Err(bad());
        }
    }
    Ok(entries)
}

fn read() -> Result<String, String> {
    let path = inventory::path()?.with_file_name("runbooks.yaml");
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()) {
        return Err("use a regular runbooks.yaml file".into());
    }
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(String::new());
    }
    read_own(&path, rustix::process::getuid().as_raw())
}

pub fn has_scope(id: &str) -> Result<bool, String> {
    Ok(parse(&read()?)?.values().any(|entry| entry.scope == id))
}
pub fn validate(text: &str) -> Result<usize, String> {
    parse(text).map(|v| v.len())
}
pub fn run(args: &[&str]) -> Result<String, String> {
    let text = read()?;
    let entries = parse(&text)?;
    if entries.is_empty() && args.first() != Some(&"list") {
        return Err(
            "No runbooks yet. Run muster runbook add or muster runbook import FILE.".into(),
        );
    }
    match args {
        ["list", rest @ ..] if rest.len() <= 1 => {
            let query = rest.first().copied().unwrap_or("").to_ascii_lowercase();
            Ok(entries
                .iter()
                .filter(|(k, v)| {
                    k.contains(&query) || v.command.to_ascii_lowercase().contains(&query)
                })
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
                .join("\n"))
        }
        ["pick" | "scope", rest @ ..] if rest.len() <= 1 => {
            let query = rest.first().copied().unwrap_or("").to_ascii_lowercase();
            let (names, rows): (Vec<_>, Vec<_>) = entries
                .iter()
                .map(|(k, v)| (*k, format!("{k:<24}  {}", v.command)))
                .filter(|(name, row)| {
                    if args[0] == "scope" {
                        name.split_once('/').is_some_and(|(id, _)| id == query)
                    } else {
                        row.to_ascii_lowercase().contains(&query)
                    }
                })
                .unzip();
            let rows: Vec<_> = rows.iter().map(String::as_str).collect();
            match muster_client::view::table(&rows, "Runbooks", true, false)? {
                Some(i) => run(&["run", names[i]]),
                None => Ok(String::new()),
            }
        }
        [mode @ ("show" | "run"), name] => {
            let entry = entries.get(name).ok_or("unknown runbook")?;
            let known = inventory::load()?;
            let mut hosts = known
                .values()
                .filter(|m| m.cluster == entry.scope)
                .peekable();
            let warning = if hosts.peek().is_none() {
                "UNKNOWN target, the name is only a label"
            } else if hosts.any(|m| m.style.production) {
                "PRODUCTION inventory"
            } else {
                "Verify the target and environment"
            };
            let preview = format!("{warning} · {name} · local execution\n{}", entry.command);
            if *mode == "show" {
                return Ok(preview);
            }
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                return Err("runbooks require an interactive terminal".into());
            }
            print!("{preview}\nType {name} to execute: ");
            io::stdout().flush().map_err(|e| e.to_string())?;
            let mut answer = String::new();
            io::stdin()
                .read_line(&mut answer)
                .map_err(|e| e.to_string())?;
            if answer.trim() != *name {
                return Err("cancelled".into());
            }
            // Run what was shown, not what the file says by now.
            if read().as_ref() != Ok(&text) {
                return Err("runbooks.yaml changed, start again".into());
            }
            let mut words = entry.command.split_ascii_whitespace();
            Err(
                std::process::Command::new(words.next().ok_or("missing program")?)
                    .args(words)
                    .exec()
                    .to_string(),
            )
        }
        _ => Err(
            "expected runbook list [FILTER], pick [FILTER], show SCOPE/NAME or run SCOPE/NAME"
                .into(),
        ),
    }
}

#[test]
fn strict_runbooks() {
    let line = "lab/status: /usr/bin/oc --context=lab get co";
    assert_eq!(parse(line).unwrap()["lab/status"].scope, "lab");
    for bad in [
        "lab/a: echo hi",
        "lab/a: /bin/echo $HOME",
        "lab/a: /bin/echo a;exit",
        "lab/a: /bin/echo \x1b",
        "lab/a: /bin/ls\nlab/a: /bin/date",
    ] {
        assert!(parse(bad).is_err())
    }
}
