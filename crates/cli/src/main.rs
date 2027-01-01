#![forbid(unsafe_code)]

mod cluster;
mod doctor;
mod fleet;
mod incident;
mod json;
mod kube;
mod monitor;
mod onboarding;
mod project;
mod recovery;
mod runbook;
mod sessions;
mod setup;
mod trust;

use muster_proto::{ClientMsg, ServerMsg, read_body, session_socket, valid_name};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const HELP: &str = "muster - terminal multiplexer for Linux

Usage: muster [-s NAME] [COMMAND]

Sessions
  muster               attach, starting the server if needed
  muster -s NAME ...   use the named session instead of the default one
  muster attach        attach to a running server
  muster ls            list workspaces and tabs
  muster sessions [list]     pick a running or saved session, or start a new one
  muster sessions new NAME [--fresh]   start a session, optionally with default settings
  muster restore       preview the saved layout without launching it
  muster kill-server   stop the server and every pane

Projects and Git
  muster template new NAME     create a split workspace in the current project
  muster template show NAME    preview local and SSH panes without launching
  muster open NAME     open ~/.config/muster/workspaces/NAME.toml as a workspace
  muster git          show branch and changed entry count
  muster review [--staged] [--view]   show local tracked changes
  muster worktree list | pick | open PATH   list roots or start a shell in one
  muster worktree new BRANCH PATH   create a new branch and worktree

Agents and notifications
  muster resume codex|claude [UUID]   resume an agent in this directory
  muster setup codex   preview and optionally install Codex status hooks
  muster setup claude  show the Claude Code hooks for status marks, and install them if you say yes
  muster done         report command completion from a Muster pane

Fleet and inventory
  Inside Muster        Ctrl+B then a to choose a fleet and open its actions
  muster --fleet       show clusters and save this preference
  muster --no-fleet    hide clusters and save this preference
  muster setup         add a cluster or import inventory
  muster inventory path|edit|import FILE
  muster inventory init|validate|list|show NAME   manage local SSH inventory
  muster cluster add|edit NAME|test NAME|remove NAME|kube NAME
  muster ssh CLUSTER/HOST    open an inventory workspace
  muster fleet open CLUSTER [--role ROLE] [--layout tabs|grid|horizontal|vertical]
  muster fleet dashboard CLUSTER[/HOST]    sample Linux CPU, memory and /var over SSH
  muster fleet health CLUSTER[/HOST] [--jobs N]    check SSH access, 8 hosts at a time
  muster fleet keys CLUSTER[/HOST] [--check]    review or only display host keys

Kubernetes and OpenShift
  muster kube pick [--via CLUSTER/HOST] [--kubeconfig PATH] [oc|kubectl]
  muster kube run [same options] CONTEXT NS ACTION    explicit cluster query
  muster kube plan [oc|kubectl] CONTEXT NS ACTION    preview an external command
  muster incident [same options] CONTEXT NS [CLUSTER/HOST ...]   preview, then open checks and SSH
  muster monitor CLUSTER nodes|pods|deployments|metrics [--alert]   read stdin

Runbooks
  muster runbook init|add|edit|import FILE
  muster runbook list [FILTER]|pick [FILTER]|show NAME|run NAME

Settings and diagnostics
  muster config path|status|edit|backup    manage user settings
  muster doctor        check sockets, config, clipboard, SSH and kernel settings
  muster --version
  muster --help

Keys: ctrl+b ? lists every key. ctrl+b q detaches.
Config: ~/.config/muster/config.toml";

/// Only the release script sets this, so any other build says what it is.
const BUILD: &str = match option_env!("MUSTER_RELEASE_BUILD") {
    Some(_) => "",
    None => " (source build)",
};

pub fn version() -> String {
    format!("{}{BUILD}", env!("CARGO_PKG_VERSION"))
}

fn sock(session: &str) -> Result<PathBuf, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    Ok(session_socket(&dir, session))
}

fn template(name: &str) -> Result<String, String> {
    use muster_server::config::{Config, quote};
    if !valid_name(name) {
        return Err("invalid template name".into());
    }
    let root = Config::path()
        .ok_or("HOME is not set")?
        .with_file_name("workspaces");
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let dir = quote(cwd.to_str().ok_or("expected a UTF-8 project path")?);
    let text = format!(
        r#"name = "{name}"
[[tab]]
name = "project"
tree = "v500 0 1"
focus = 0
pane = [{{ name = "code", dir = {dir} }}, {{ name = "tests", dir = {dir} }}]
[[tab]]
name = "logs"
dir = {dir}
"#
    );
    muster_server::config::parse_workspace(&text)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)
        .map_err(|e| e.to_string())?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join(format!("{name}.toml")))
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "Created {name}. Preview with muster template show {name}"
    ))
}

fn open(session: &str, name: &str) -> Result<String, String> {
    if !valid_name(name) {
        return Err("a workspace name is lower-case letters, digits, dash and underscore".into());
    }
    let mut s = match UnixStream::connect(sock(session)?) {
        Ok(s) => s,
        Err(_) => start_server(session)?,
    };
    let env = ["SSH_AUTH_SOCK", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"]
        .iter()
        .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
        .collect();
    s.write_all(
        &ClientMsg::Open {
            name: name.into(),
            env,
        }
        .encode(),
    )
    .map_err(|e| e.to_string())?;
    match read_body(&mut s)
        .ok()
        .and_then(|b| ServerMsg::decode(&b).ok())
    {
        Some(ServerMsg::Info(text)) => text
            .strip_prefix("error: ")
            .map_or(Ok(text.clone()), |e| Err(e.to_string())),
        _ => Err(no_answer()),
    }
}

fn no_answer() -> String {
    if std::env::var_os("MUSTER").is_some() {
        "the server takes no commands from programs inside its own panes; run this in a terminal outside muster".into()
    } else {
        "the server did not answer".into()
    }
}

fn start_server(session: &str) -> Result<UnixStream, String> {
    launch_server(session, false).map(|(stream, _)| stream)
}

/// The connection, and whether it leads to the server started here rather than to another one.
fn launch_server(session: &str, fresh: bool) -> Result<(UnixStream, bool), String> {
    let path = sock(session)?;
    let log = path.with_extension("log");
    if let Some(dir) = path.parent() {
        let _ = std::fs::DirBuilder::new().mode(0o700).create(dir);
    }
    let err = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log)
        .inspect(|f| {
            let _ = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600));
        })
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    // By its real path the server is named muster in ps; the link is the fallback after an upgrade.
    let exe = std::env::current_exe()
        .ok()
        .filter(|p| p.exists())
        .unwrap_or_else(|| "/proc/self/exe".into());
    let mut child = Command::new(exe)
        .args(["__server", session])
        .args(fresh.then_some("--fresh"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(err)
        .spawn()
        .map_err(|e| format!("cannot start the server: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(s) = UnixStream::connect(&path) {
            let ours = rustix::net::sockopt::socket_peercred(&s)
                .is_ok_and(|c| c.pid.as_raw_nonzero().get() as u32 == child.id());
            return Ok((s, ours));
        }
        if let Ok(Some(_)) = child.try_wait() {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            return Err(format!(
                "the server did not start: {}",
                text.lines().last().unwrap_or("no reason logged")
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("the server did not start in time".into())
}

fn attach(session: &str, start: bool, show_fleet: bool) -> Result<String, String> {
    if std::env::var_os("MUSTER").is_some() {
        return Err("already inside muster".into());
    }
    let path = sock(session)?;
    let stream = match UnixStream::connect(&path) {
        Ok(_) if start && doctor::older_than_this_binary(&path) => switch_build(session)?,
        Ok(s) => s,
        Err(_) if start => start_server(session)?,
        Err(_) => return Err("no server is running".into()),
    };
    muster_client::attach(
        stream,
        show_fleet || (!muster_server::is_fresh(session) && muster_server::config::fleet_visible()),
    )
}

/// After an upgrade the old server keeps running; only the user may end it.
fn switch_build(session: &str) -> Result<UnixStream, String> {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    let path = sock(session)?;
    // Connect only after the answer: the server drops a connection that stays silent.
    let connect = || UnixStream::connect(&path).map_err(|_| "no server is running".to_string());
    if !stdin.is_terminal() {
        return connect();
    }
    eprint!(
        "muster: this session was started by an older build.\n  Enter  attach to it as it is\n  r      restart it with the new build; everything running in it is closed\n> "
    );
    let mut answer = String::new();
    let _ = stdin.lock().read_line(&mut answer);
    if answer.trim() != "r" {
        return connect();
    }
    let mut old = connect()?;
    old.write_all(&ClientMsg::KillServer.encode())
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while UnixStream::connect(&path).is_ok() {
        if Instant::now() > deadline {
            return Err("the old server did not stop".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    start_server(session)
}

fn list(session: &str) -> Result<String, String> {
    let mut s =
        UnixStream::connect(sock(session)?).map_err(|_| "no server is running".to_string())?;
    s.write_all(&ClientMsg::List.encode())
        .map_err(|_| no_answer())?;
    match read_body(&mut s)
        .ok()
        .and_then(|b| ServerMsg::decode(&b).ok())
    {
        Some(ServerMsg::Info(text)) => Ok(text.trim_end().to_string()),
        _ => Err(no_answer()),
    }
}

fn fallback_shell(why: &str) -> ExitCode {
    eprintln!("muster: {why}");
    if std::env::var_os("MUSTER").is_none() {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| s.starts_with('/'))
            .unwrap_or_else(|| "/bin/sh".into());
        eprintln!("muster: starting {shell} instead");
        let e = Command::new(&shell).exec();
        eprintln!("muster: {shell}: {e}");
    }
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut session = "default";
    if let ["-s" | "--session", name, ..] = args.as_slice() {
        session = name;
        args.drain(..2);
    }
    if session.starts_with('-') || !valid_name(session) {
        eprintln!("muster: a session name is lower-case letters, digits, dash and underscore");
        return ExitCode::FAILURE;
    }
    let result = match args.as_slice() {
        ["__pane", "shell", shell] => Err(format!(
            "{shell}: {}",
            muster_server::pane_helper(Some(shell), &[])
        )),
        ["__pane", "exec", program @ ..] => Err(format!(
            "{}: {}",
            program.first().unwrap_or(&""),
            muster_server::pane_helper(None, program)
        )),
        ["__server"] | ["__server", _] | ["__server", _, "--fresh"] => {
            match muster_server::run(args.get(1).copied().unwrap_or("default"), args.len() == 3) {
                Ok(()) => Ok(String::new()),
                Err(why) => {
                    eprintln!("{why}");
                    return ExitCode::FAILURE;
                }
            }
        }
        [flag @ ("--fleet"|"--no-fleet")] if std::env::var_os("MUSTER").is_some()=>Err(format!("Already inside Muster. Press Ctrl+B then F to toggle clusters ({flag}).")),
        [flag @ ("--fleet"|"--no-fleet")] => muster_server::config::remember_fleet(*flag=="--fleet").and_then(|_|attach(session,true,*flag=="--fleet")),
        [] => match attach(session, true, false) {
            Ok(line) => Ok(line),
            Err(why) => return fallback_shell(&why),
        },
        ["attach"] => attach(session, false, false),
        ["sessions", tail @ ..] => sessions::run(tail),
        ["setup", "claude", "-h" | "--help"] => Ok("Usage: muster setup claude\nPreview hooks and optionally install them in Claude settings.".into()),
        [cmd @ ("ls" | "attach" | "doctor" | "kill-server" | "open" | "setup"), "-h" | "--help"] => {
            let prefix = format!("muster {cmd} ");
            let line = HELP.lines().find(|line| line.trim_start().starts_with(&prefix)).unwrap_or(HELP);
            Ok(format!("Usage: {}",line.trim().replacen("muster ", "muster [-s NAME] ",1)))
        }
        ["setup"]|["cluster",..]|["config",..]|["inventory","path"|"edit"|"import",..]|["runbook","init"|"add"|"edit"|"import",..]=>onboarding::run(&args),
        ["__setup",action]=>onboarding::pane(action),
        ["monitor",tail @ ..]=>monitor::stream(tail),
        ["kube",mode@("pick"|"run"),tail @ ..]=>cluster::run(mode,tail),
        ["kube","plan",tail @ ..]=>kube::preview(tail),
        ["runbook",tail @ ..]=>runbook::run(tail),
        ["fleet","dashboard",id]=>trust::dashboard(id,None),
        ["fleet", "health", id] => trust::health_all(id, &trust::JOBS.to_string()),
        ["fleet", "health", id, "--jobs", jobs] => trust::health_all(id, jobs),
        ["fleet", "keys", id] => trust::keys(id, false),
        ["fleet", "keys", id, "--check"] => trust::keys(id, true),
        ["incident", tail @ ..] => incident::run(session, tail),
        ["__snapshot", kind, scope @ ..] => incident::snapshot(kind, scope),
        ["__fleet_review",id,stamp,action]=>trust::menu(id,stamp,action),
        ["__hostkey",token,reason,kind,blob]=>return trust::capture(token,reason,kind,blob),
        ["__connect",id,stamp,program @ ..]=>trust::connect(id,stamp,program),
        ["inventory"|"fleet"|"ssh",..]=>fleet::run(session,&args),
        ["open", name] if !name.starts_with('-') => open(session, name),
        ["template","new",name]=>template(name),
        ["template","show",name]=>muster_server::preview_workspace(name),
        ["restore"] => muster_server::preview_layout(session),
        ["resume",agent]=>recovery::resume(agent,None),
        ["resume",agent,id]=>recovery::resume(agent,Some(id)),
        ["done"]=>{
            if std::env::var("MUSTER").as_deref()==Ok("1") && rustix::termios::isatty(std::io::stdout()){
                std::io::stdout().write_all(b"\x1b]7717;complete\x07").map(|_|String::new()).map_err(|e|e.to_string())
            }else{Err("done needs a Muster terminal".into())}
        }
        ["git"] => project::status(),
        ["review"] => project::review(false),
        ["review", "--staged"] => project::review(true),
        ["review","--view"]=>project::view(false),
        ["review","--staged","--view"] | ["review","--view","--staged"]=>project::view(true),
        ["worktree","pick"]=>project::pick(),
        ["worktree", "list"] => project::worktrees(None),
        ["worktree", "new", branch, path] => project::create(branch,path),
        ["worktree", "open", path] => project::worktrees(Some(path)),
        ["ls"] => list(session),
        ["doctor"] => {
            let report = doctor::run(session);
            println!("{}", report.lines.join("\n"));
            return if report.failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
        ["setup", agent @ ("codex" | "claude")] => setup::install(*agent=="codex", &mut std::io::stdin().lock(), &mut std::io::stdout()),
        ["kill-server"] => sock(session)
            .and_then(|p| UnixStream::connect(p).map_err(|_| "no server is running".to_string()))
            .and_then(|mut s| {
                // Stay until the server hangs up: it checks who is asking.
                s.write_all(&ClientMsg::KillServer.encode())
                    .and_then(|_| s.set_read_timeout(Some(Duration::from_secs(3))))
                    .map_err(|e| e.to_string())?;
                let _ = std::io::Read::read(&mut s, &mut [0]);
                match sock(session).map(UnixStream::connect) {
                    Ok(Ok(_)) => Err(no_answer()),
                    _ => Ok(String::new()),
                }
            }),
        ["--version" | "-V"] => Ok(format!("muster {}", version())),
        ["--help" | "-h"] => Ok(HELP.into()),
        _ => Err(format!("unknown arguments\n\n{HELP}")),
    };
    match result {
        Ok(line) => {
            // A pager or head may finish before consuming the entire diff.
            if !line.is_empty()
                && let Err(error) = writeln!(std::io::stdout().lock(), "{line}")
                && error.kind() != std::io::ErrorKind::BrokenPipe
            {
                eprintln!("muster: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("muster: {why}");
            ExitCode::FAILURE
        }
    }
}
