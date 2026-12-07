#![forbid(unsafe_code)]

mod json;
mod setup;

use muster_proto::{ClientMsg, ServerMsg, read_body, socket_path};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const HELP: &str = "muster - terminal multiplexer for Claude Code

Usage:
  muster               attach, starting the server if needed
  muster attach        attach to a running server
  muster ls            list workspaces and tabs
  muster setup claude  show the Claude Code hooks for status marks, and install them if you say yes
  muster kill-server   stop the server and every pane
  muster --version
  muster --help

Keys: ctrl+b ? lists every key. ctrl+b q detaches.
Config: ~/.config/muster/config.toml";

fn sock() -> Result<PathBuf, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    Ok(socket_path(&dir))
}

fn start_server() -> Result<UnixStream, String> {
    let path = sock()?;
    let log = path.with_file_name("server.log");
    if let Some(dir) = path.parent() {
        let _ = std::fs::DirBuilder::new().mode(0o700).create(dir);
    }
    let err = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let mut child = Command::new("/proc/self/exe")
        .arg("__server")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(err)
        .spawn()
        .map_err(|e| format!("cannot start the server: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(s) = UnixStream::connect(&path) {
            return Ok(s);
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

fn attach(start: bool) -> Result<String, String> {
    if std::env::var_os("MUSTER").is_some() {
        return Err("already inside muster".into());
    }
    let stream = match UnixStream::connect(sock()?) {
        Ok(s) => s,
        Err(_) if start => start_server()?,
        Err(_) => return Err("no server is running".into()),
    };
    muster_client::attach(stream)
}

fn list() -> Result<String, String> {
    let mut s = UnixStream::connect(sock()?).map_err(|_| "no server is running".to_string())?;
    s.write_all(&ClientMsg::List.encode())
        .map_err(|e| e.to_string())?;
    match read_body(&mut s)
        .ok()
        .and_then(|b| ServerMsg::decode(&b).ok())
    {
        Some(ServerMsg::Info(text)) => Ok(text.trim_end().to_string()),
        _ => Err("the server did not answer".into()),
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
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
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
        ["__server"] => match muster_server::run() {
            Ok(()) => Ok(String::new()),
            Err(why) => {
                eprintln!("{why}");
                return ExitCode::FAILURE;
            }
        },
        [] => match attach(true) {
            Ok(line) => Ok(line),
            Err(why) => return fallback_shell(&why),
        },
        ["attach"] => attach(false),
        ["ls"] => list(),
        ["setup", "claude"] => setup::claude(&mut std::io::stdin().lock(), &mut std::io::stdout()),
        ["kill-server"] => sock()
            .and_then(|p| UnixStream::connect(p).map_err(|_| "no server is running".to_string()))
            .and_then(|mut s| {
                s.write_all(&ClientMsg::KillServer.encode())
                    .map(|_| String::new())
                    .map_err(|e| e.to_string())
            }),
        ["--version" | "-V"] => Ok(format!("muster {}", env!("CARGO_PKG_VERSION"))),
        ["--help" | "-h"] => Ok(HELP.into()),
        _ => Err(format!("unknown arguments\n\n{HELP}")),
    };
    match result {
        Ok(line) => {
            if !line.is_empty() {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("muster: {why}");
            ExitCode::FAILURE
        }
    }
}
