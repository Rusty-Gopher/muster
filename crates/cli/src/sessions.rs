//! Lists and starts sessions before attaching. Looking never starts, attaches or changes anything.
use crate::{attach, doctor, launch_server, sock, trust::prompt};
use muster_client::view::table;
use muster_proto::{ClientMsg, ServerMsg, read_body, valid_name};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(1);
const MAX_FOUND: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Running(String),
    Silent,
    Saved,
    Unreadable(String),
}

/// `None` when nothing listens, so a socket left by a crash does not count.
fn probe(path: &Path) -> Option<State> {
    let mut s = UnixStream::connect(path).ok()?;
    let answer = s
        .set_read_timeout(Some(WAIT))
        .and_then(|_| s.write_all(&ClientMsg::List.encode()))
        .and_then(|_| read_body(&mut s))
        .ok()
        .and_then(|b| ServerMsg::decode(&b).ok());
    let Some(ServerMsg::Info(text)) = answer else {
        return Some(State::Silent);
    };
    let tabs = text.lines().filter(|l| l.starts_with(' ')).count();
    let spaces = text.lines().count() - tabs;
    Some(State::Running(format!("{spaces} workspaces, {tabs} tabs")))
}

fn names(dir: Option<&Path>, suffix: &str) -> Vec<String> {
    let entries = dir.and_then(|d| std::fs::read_dir(d).ok());
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(suffix)?.to_string()))
        .filter(|n| valid_name(n))
        .take(MAX_FOUND)
        .collect()
}

fn find() -> Result<BTreeMap<String, State>, String> {
    let runtime = sock("default")?;
    let mut found = BTreeMap::new();
    for name in names(muster_server::state_dir().as_deref(), ".layout.toml") {
        let state = match muster_server::preview_layout(&name) {
            Ok(_) => State::Saved,
            Err(e) => State::Unreadable(e),
        };
        found.insert(name, state);
    }
    // Each server gets its own thread, so one that hangs costs one second in all.
    let (tx, rx) = channel();
    let mut waiting = names(runtime.parent(), ".sock");
    for name in waiting.clone() {
        let (tx, path) = (tx.clone(), sock(&name)?);
        std::thread::spawn(move || tx.send((name, probe(&path))));
    }
    drop(tx);
    let end = Instant::now() + WAIT + WAIT / 2;
    while let Ok((name, state)) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        waiting.retain(|n| *n != name);
        if let Some(state) = state {
            found.insert(name, state);
        }
    }
    found.extend(waiting.into_iter().map(|name| (name, State::Silent)));
    Ok(found)
}

fn row(name: &str, state: &State) -> String {
    let older = sock(name).is_ok_and(|p| doctor::older_than_this_binary(&p));
    let mut text = match state {
        State::Running(what) if older => format!("Running, older build · {what}"),
        State::Running(what) => format!("Running · {what}"),
        State::Silent => "Running · does not answer".into(),
        State::Saved => "Stopped · saved layout".into(),
        State::Unreadable(_) => "Stopped · saved layout cannot be read".into(),
    };
    if muster_server::is_fresh(name) {
        text.push_str(" · own settings");
    }
    format!("{name:<20}  {text}")
}

fn terminal() -> Result<(), String> {
    if std::env::var_os("MUSTER").is_some() {
        return Err("detach first with Ctrl+B then q, or run this outside muster".into());
    }
    if !rustix::termios::isatty(std::io::stdin()) || !rustix::termios::isatty(std::io::stdout()) {
        return Err("muster needs a terminal".into());
    }
    Ok(())
}

fn create(name: &str, fresh: bool) -> Result<String, String> {
    if !valid_name(name) {
        return Err("a session name is lower-case letters, digits, dash and underscore".into());
    }
    terminal()?;
    let taken = || format!("{name} is already in use, choose another name");
    if UnixStream::connect(sock(name)?).is_ok()
        || muster_server::layout_path(name).is_some_and(|p| p.symlink_metadata().is_ok())
    {
        return Err(taken());
    }
    let (stream, ours) = launch_server(name, fresh)?;
    // Someone else may have started the same name in between; that session is theirs.
    if !ours {
        return Err(taken());
    }
    muster_client::attach(stream, !fresh && muster_server::config::fleet_visible())
}

fn start_saved(name: &str) -> Result<String, String> {
    let before = muster_server::preview_layout(name)?;
    println!("{before}\n");
    println!("SSH panes stay disconnected until you press r in them.");
    if !matches!(
        prompt(&format!("Start {name} with this layout? [y/N]"))?.as_str(),
        "y" | "Y" | "yes"
    ) {
        return Err("not started".into());
    }
    if UnixStream::connect(sock(name)?).is_err()
        && muster_server::preview_layout(name).as_ref() != Ok(&before)
    {
        return Err("the saved layout changed, choose it again".into());
    }
    attach(name, true, false)
}

fn pick() -> Result<String, String> {
    terminal()?;
    loop {
        let found: Vec<_> = find()?.into_iter().collect();
        let mut rows: Vec<String> = found.iter().map(|(n, s)| row(n, s)).collect();
        rows.push("+ New session".into());
        rows.push("+ New session with fresh settings".into());
        let shown: Vec<&str> = rows.iter().map(String::as_str).collect();
        let Some(i) = table(&shown, "Sessions", true, false)? else {
            return Ok(String::new());
        };
        let result = match found.get(i) {
            Some((name, State::Running(_))) => attach(name, false, false),
            Some((name, State::Silent)) => Err(format!(
                "{name} does not answer. Its programs may still run, so nothing was changed."
            )),
            Some((name, State::Saved)) => start_saved(name),
            Some((name, State::Unreadable(e))) => Err(format!("{name}: {e}")),
            None => match prompt("Name for the new session, or Enter to go back:")? {
                name if name.is_empty() => continue,
                name => create(&name, i == found.len() + 1),
            },
        };
        match result {
            Ok(line) => return Ok(line),
            Err(e) => prompt(&format!("{e}\nPress Enter to go back"))?,
        };
    }
}

pub fn run(args: &[&str]) -> Result<String, String> {
    match args {
        [] => pick(),
        ["list"] => {
            let rows: Vec<_> = find()?.iter().map(|(n, s)| row(n, s)).collect();
            if rows.is_empty() {
                return Ok("no sessions".into());
            }
            Ok(rows.join("\n"))
        }
        ["new", name] => create(name, false),
        ["new", name, "--fresh"] | ["new", "--fresh", name] => create(name, true),
        _ => Err("expected sessions, sessions list or sessions new NAME [--fresh]".into()),
    }
}
