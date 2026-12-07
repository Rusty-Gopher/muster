use muster_proto::{ClientMsg, Hello, ServerMsg, VERSION, read_body, socket_path};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

struct Server {
    dir: PathBuf,
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mu-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    d
}

fn spawn(d: &PathBuf) -> Child {
    Command::new(env!("CARGO_BIN_EXE_muster"))
        .arg("__server")
        .env("XDG_RUNTIME_DIR", d)
        .env("HOME", d)
        .env("SHELL", "/bin/bash")
        .env("KITTY_WINDOW_ID", "7")
        .env("TERM_PROGRAM", "outer")
        .env("VTE_VERSION", "7600")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn server(name: &str) -> Server {
    let d = dir(name);
    let child = spawn(&d);
    let sock = socket_path(&d);
    let end = Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(&sock).is_err() {
        assert!(Instant::now() < end, "server did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    Server { dir: d, child }
}

struct Client {
    stream: UnixStream,
    rx: Receiver<ServerMsg>,
    screen: Vec<String>,
    ended: Option<ServerMsg>,
}

fn hello(cols: u16, rows: u16) -> Hello {
    Hello {
        version: VERSION,
        cols,
        rows,
        env: vec![
            ("SSH_AUTH_SOCK".into(), "/agent/sock".into()),
            ("EVIL_VAR".into(), "set".into()),
        ],
        ..Hello::default()
    }
}

fn attach(s: &Server, h: Hello) -> Client {
    let mut stream = UnixStream::connect(socket_path(&s.dir)).unwrap();
    stream.write_all(&ClientMsg::Hello(h).encode()).unwrap();
    let mut reader = stream.try_clone().unwrap();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        while let Ok(body) = read_body(&mut reader) {
            let Ok(m) = ServerMsg::decode(&body) else {
                break;
            };
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    Client {
        stream,
        rx,
        screen: Vec::new(),
        ended: None,
    }
}

impl Client {
    fn send(&mut self, m: ClientMsg) {
        self.stream.write_all(&m.encode()).unwrap();
    }

    fn keys(&mut self, s: &str) {
        self.send(ClientMsg::Input(s.as_bytes().to_vec()));
    }

    fn text(&self) -> String {
        self.screen.join("\n")
    }

    fn pump(&mut self, wait: Duration) -> bool {
        match self.rx.recv_timeout(wait) {
            Ok(ServerMsg::Frame(f)) => {
                self.screen.resize(f.rows as usize, String::new());
                for (y, cells) in f.lines {
                    self.screen[y as usize] = cells
                        .iter()
                        .map(|c| c.ch)
                        .collect::<String>()
                        .trim_end()
                        .to_string();
                }
                true
            }
            Ok(ServerMsg::Hello { .. }) => true,
            Ok(other) => {
                self.ended = Some(other);
                false
            }
            Err(_) => false,
        }
    }

    fn wait_for(&mut self, needle: &str) -> Duration {
        let start = Instant::now();
        while !self.text().contains(needle) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no {needle:?} in:\n{}",
                self.text()
            );
            self.pump(Duration::from_millis(50));
        }
        start.elapsed()
    }

    fn wait_end(&mut self) -> ServerMsg {
        let start = Instant::now();
        while self.ended.is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "still attached");
            self.pump(Duration::from_millis(50));
        }
        self.ended.clone().unwrap()
    }

    fn value(&mut self, command: &str) -> String {
        let tag = format!("V{}", self.text().len());
        self.keys(&format!("echo \"<\"\"{tag}:$({command})>\"\r"));
        let open = format!("<{tag}:");
        let start = Instant::now();
        loop {
            let joined: String = self.screen.concat();
            if let Some(v) = joined
                .rsplit(&open)
                .next()
                .filter(|_| joined.contains(&open))
                .and_then(|r| r.split('>').next().filter(|_| r.contains('>')))
            {
                return v.to_string();
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no value for {command:?} in:\n{}",
                self.text()
            );
            self.pump(Duration::from_millis(50));
        }
    }
}

#[test]
fn fr_01_detach_and_reattach_keeps_the_pane() {
    let s = server("fr01");
    let mut a = attach(&s, hello(100, 30));
    a.keys("echo mark$((40+2))\r");
    a.wait_for("mark42");
    let pid = a.value("echo $$");
    a.send(ClientMsg::Detach);
    assert_eq!(a.wait_end(), ServerMsg::Detached("detached".into()));
    drop(a);
    let mut b = attach(&s, hello(100, 30));
    b.wait_for("mark42");
    assert_eq!(b.value("echo $$"), pid);
}

#[test]
fn fr_01_pane_survives_a_client_that_vanishes() {
    let s = server("fr01b");
    let mut a = attach(&s, hello(80, 24));
    let pid = a.value("echo $$");
    a.stream.shutdown(std::net::Shutdown::Both).unwrap();
    drop(a);
    std::thread::sleep(Duration::from_millis(100));
    let mut b = attach(&s, hello(80, 24));
    assert_eq!(b.value("echo $$"), pid);
}

#[test]
fn sr_06_pane_inherits_only_its_terminal_and_server_is_not_dumpable() {
    let s = server("sr06");
    let mut a = attach(&s, hello(120, 30));
    let pid = a.value("echo $$");
    std::thread::sleep(Duration::from_millis(200));
    let fds: Vec<String> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .map(|e| {
            std::fs::read_link(e.unwrap().path())
                .unwrap()
                .display()
                .to_string()
        })
        .collect();
    assert!(
        fds.len() >= 3 && fds.iter().all(|f| f.starts_with("/dev/pts/")),
        "{fds:?}"
    );
    assert!(std::fs::read(format!("/proc/{}/environ", s.child.id())).is_err());
}

#[test]
fn tr_02_tr_03_tr_22_pane_environment() {
    let s = server("env");
    let mut a = attach(&s, hello(120, 30));
    let v = a.value("echo $TERM,$COLORTERM,[$KITTY_WINDOW_ID$TERM_PROGRAM$VTE_VERSION],$SSH_AUTH_SOCK,[$EVIL_VAR],$MUSTER,$0");
    assert_eq!(v, "xterm-256color,truecolor,[],/agent/sock,[],1,-bash");
}

#[test]
fn tr_09_resize_reaches_the_program() {
    let s = server("tr09");
    let mut a = attach(&s, hello(80, 24));
    assert_eq!(a.value("stty size"), "24 80");
    a.send(ClientMsg::Resize { cols: 50, rows: 10 });
    assert_eq!(a.value("stty size"), "10 50");
    assert_eq!(a.screen.len(), 10);
}

#[test]
fn tr_10_one_megabyte_paste_arrives_intact() {
    let s = server("tr10");
    let mut a = attach(&s, hello(80, 24));
    a.keys("stty -echo; wc -c; stty echo\r");
    std::thread::sleep(Duration::from_millis(300));
    let line = format!("{}\n", "a".repeat(127));
    a.send(ClientMsg::Paste(line.repeat(8192).into_bytes()));
    a.keys("\x04");
    a.wait_for("1048576");
}

#[test]
fn tr_12_output_flood_stays_interruptible() {
    let s = server("tr12");
    let mut a = attach(&s, hello(120, 40));
    a.keys("yes\r");
    a.wait_for("y\ny\ny");
    std::thread::sleep(Duration::from_millis(500));
    a.keys("\x03");
    a.keys("echo stop$((1+1))\r");
    let took = a.wait_for("stop2");
    eprintln!("ctrl+c to prompt after a flood: {took:?}");
    assert!(took < Duration::from_millis(1000), "{took:?}");
}

#[test]
fn tr_15_exit_closes_the_pane_and_the_server() {
    let mut s = server("tr15");
    let mut a = attach(&s, hello(80, 24));
    a.keys("exit\r");
    assert_eq!(a.wait_end(), ServerMsg::Exited);
    assert!(s.child.wait().unwrap().success());
    assert!(!socket_path(&s.dir).exists());
}

#[test]
fn tr_20_version_mismatch_leaves_the_pane_running() {
    let s = server("tr20");
    let mut a = attach(&s, hello(80, 24));
    let pid = a.value("echo $$");
    let old = attach(
        &s,
        Hello {
            version: VERSION + 1,
            ..hello(80, 24)
        },
    );
    assert_eq!(
        old.rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        ServerMsg::Hello { version: VERSION }
    );
    assert!(old.rx.recv_timeout(Duration::from_secs(5)).is_err());
    assert_eq!(a.value("echo $$"), pid);
}

#[test]
fn tr_21_second_client_takes_over() {
    let s = server("tr21");
    let mut a = attach(&s, hello(80, 24));
    let pid = a.value("echo $$");
    let mut b = attach(&s, hello(90, 20));
    assert_eq!(
        a.wait_end(),
        ServerMsg::Detached("another client attached".into())
    );
    assert_eq!(b.value("echo $$"), pid);
    assert_eq!(b.value("stty size"), "20 90");
}

#[test]
fn sr_04_messages_before_hello_and_garbage_do_nothing() {
    let s = server("sr04");
    let mut a = attach(&s, hello(80, 24));
    a.wait_for("$");
    let before = a.value("echo ok");
    for first in [
        ClientMsg::Input(b"echo INJECTED\r".to_vec()).encode(),
        ClientMsg::Paste(b"echo INJECTED\r".to_vec()).encode(),
        ClientMsg::Resize { cols: 10, rows: 5 }.encode(),
        vec![9, 0, 0, 0, 9, 2, 3, 4, 5, 6, 7, 8, 9],
        vec![255; 64],
    ] {
        let mut raw = UnixStream::connect(socket_path(&s.dir)).unwrap();
        raw.write_all(&first).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(read_body(&mut raw).is_err());
    }
    assert_eq!(before, "ok");
    assert_eq!(a.value("stty size"), "24 80");
    assert!(!a.text().contains("INJECTED"));
}

#[test]
fn sr_01_server_refuses_a_loose_directory_and_keeps_socket_private() {
    let d = dir("sr01");
    std::fs::create_dir(d.join("muster")).unwrap();
    std::fs::set_permissions(d.join("muster"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = spawn(&d).wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("0700"));
    assert!(!socket_path(&d).exists());
    std::fs::remove_dir_all(&d).unwrap();

    let s = server("sr01b");
    let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(s.dir.join("muster")), 0o700);
    assert_eq!(mode(socket_path(&s.dir)), 0o600);
}

#[test]
fn sr_01_second_server_does_not_disturb_the_first() {
    let s = server("sr01c");
    let mut a = attach(&s, hello(80, 24));
    let pid = a.value("echo $$");
    for _ in 0..3 {
        let out = spawn(&s.dir).wait_with_output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("already running"));
    }
    assert!(socket_path(&s.dir).exists());
    let mut b = attach(&s, hello(80, 24));
    assert_eq!(b.value("echo $$"), pid);
}

#[test]
fn sr_09_title_report_query_gets_no_reply_through_a_real_pane() {
    let s = server("sr09");
    let mut a = attach(&s, hello(80, 24));
    a.keys("printf '\\033]0;echo PWNED\\007\\033[21t'; sleep 0.5; echo fin$((1+1))\r");
    a.wait_for("fin2");
    std::thread::sleep(Duration::from_millis(300));
    a.pump(Duration::from_millis(200));
    assert!(
        !a.text()
            .lines()
            .any(|l| l.trim_start().starts_with("PWNED") || l.contains("lecho PWNED")),
        "{}",
        a.text()
    );
}
