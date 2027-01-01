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

const PLAIN: &str = "[sidebar]\nvisible = false\n";

fn write_config(d: &std::path::Path, text: &str) {
    std::fs::create_dir_all(d.join("muster")).unwrap();
    std::fs::set_permissions(d.join("muster"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(d.join("muster/config.toml"), text).unwrap();
    std::fs::set_permissions(
        d.join("muster/config.toml"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
}

fn spawn(d: &PathBuf) -> Child {
    Command::new(env!("CARGO_BIN_EXE_muster"))
        .arg("__server")
        .env("XDG_RUNTIME_DIR", d)
        .env("HOME", d)
        .env("XDG_CONFIG_HOME", d)
        .env("XDG_STATE_HOME", d.join("state"))
        .env("EDITOR", d.join("fake-editor"))
        .env("MUSTER_TEST_FAULT", "1")
        .env_remove("VISUAL")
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
    server_with(name, PLAIN)
}

fn server_with(name: &str, config: &str) -> Server {
    let d = dir(name);
    write_config(&d, config);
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
    bells: usize,
    asked: usize,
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
        bells: 0,
        asked: 0,
    }
}

impl Client {
    fn send(&mut self, m: ClientMsg) {
        self.stream.write_all(&m.encode()).unwrap();
    }

    fn keys(&mut self, s: &str) {
        self.send(ClientMsg::Input(s.as_bytes().to_vec()));
    }

    fn prefix(&mut self, key: &str) {
        self.keys(&format!("\x02{key}"));
    }

    fn bar(&self) -> String {
        let top = self.screen.first().cloned().unwrap_or_default();
        format!("{top} {}", self.screen.last().cloned().unwrap_or_default())
    }

    fn wait_bar(&mut self, needle: &str) {
        let start = Instant::now();
        while !self.bar().contains(needle) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no {needle:?} in bar {:?}",
                self.bar()
            );
            self.pump(Duration::from_millis(50));
        }
    }

    fn settle(&mut self) {
        let start = Instant::now();
        while self.pump(Duration::from_millis(150)) {
            assert!(start.elapsed() < Duration::from_secs(15));
        }
    }

    fn text(&self) -> String {
        self.screen.join("\n")
    }

    fn pump(&mut self, wait: Duration) -> bool {
        match self.rx.recv_timeout(wait) {
            Ok(ServerMsg::Frame(f)) => {
                self.bells += f.bell as usize;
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
            Ok(ServerMsg::Hello { .. } | ServerMsg::Info(_)) => true,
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
        self.asked += 1;
        let tag = format!("V{}q", self.asked);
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
    a.prefix("q");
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
    assert_eq!(a.value("stty size"), "23 80");
    a.send(ClientMsg::Resize { cols: 50, rows: 10 });
    assert_eq!(a.value("stty size"), "9 50");
    assert_eq!(a.screen.len(), 10);
}

#[test]
fn tr_10_one_megabyte_paste_arrives_intact() {
    let s = server("tr10");
    let mut a = attach(&s, hello(80, 24));
    a.keys("stty -echo; wc -c; stty echo\r");
    std::thread::sleep(Duration::from_millis(300));
    let line = format!("{}\n", "a".repeat(127));
    let mut paste = b"\x1b[200~".to_vec();
    paste.extend(line.repeat(8192).into_bytes());
    paste.extend(b"\x1b[201~");
    for chunk in paste.chunks(300_000) {
        a.send(ClientMsg::Input(chunk.to_vec()));
    }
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
    assert_eq!(b.value("stty size"), "19 90");
}

#[test]
fn sr_04_messages_before_hello_and_garbage_do_nothing() {
    let s = server("sr04");
    let mut a = attach(&s, hello(80, 24));
    a.wait_for("$");
    let before = a.value("echo ok");
    for first in [
        ClientMsg::Input(b"echo INJECTED\r".to_vec()).encode(),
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
    assert_eq!(a.value("stty size"), "23 80");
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

fn list(s: &Server) -> String {
    let mut raw = UnixStream::connect(socket_path(&s.dir)).unwrap();
    raw.write_all(&ClientMsg::List.encode()).unwrap();
    match ServerMsg::decode(&read_body(&mut raw).unwrap()).unwrap() {
        ServerMsg::Info(t) => t,
        other => panic!("{other:?}"),
    }
}

#[test]
fn fr_04_tabs_create_switch_rename_reorder_close() {
    let s = server("fr04");
    let mut a = attach(&s, hello(100, 30));
    let first = a.value("echo $$");
    a.prefix("c");
    a.wait_bar(" 2 ");
    let second = a.value("echo $$");
    assert_ne!(first, second);
    a.prefix("1");
    a.settle();
    assert_eq!(a.value("echo $$"), first);
    a.prefix("n");
    a.settle();
    assert_eq!(a.value("echo $$"), second);
    a.prefix("p");
    a.settle();
    assert_eq!(a.value("echo $$"), first);
    a.prefix("T");
    a.keys("build\x1b[200~ box\x1b[201~\r");
    a.wait_bar(" 1 build box ");
    a.prefix(">");
    a.wait_bar(" 2 build box");
    assert_eq!(list(&s), "main (current)\n  1 shell\n  2 build box *\n");
    a.prefix("X");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell *\n");
    assert_eq!(a.value("echo $$"), second);
}

#[test]
fn tr_08_new_tab_starts_in_the_focused_directory() {
    let s = server("tr08");
    let mut a = attach(&s, hello(100, 30));
    let sub = s.dir.join("deep dir");
    std::fs::create_dir(&sub).unwrap();
    a.keys(&format!("cd '{}'\r", sub.display()));
    a.settle();
    a.prefix("c");
    a.wait_bar(" 2 ");
    assert_eq!(a.value("pwd"), sub.display().to_string());
}

#[test]
fn fr_24_workspaces_create_pick_rename_close() {
    let s = server("fr24");
    let mut a = attach(&s, hello(100, 30));
    let first = a.value("echo $$");
    a.prefix("N");
    a.keys("api\r");
    a.wait_bar("api ");
    let second = a.value("echo $$");
    assert_eq!(list(&s), "main\n  1 shell *\napi (current)\n  1 shell *\n");
    a.prefix("w");
    a.wait_for("workspaces");
    a.keys("k\r");
    a.wait_bar("main ");
    assert_eq!(a.value("echo $$"), first);
    a.prefix("W");
    a.keys("\x7f\x7f\x7f\x7fcore\r");
    a.wait_bar("core ");
    a.prefix("D");
    a.wait_bar("api ");
    assert_eq!(list(&s), "api (current)\n  1 shell *\n");
    assert_eq!(a.value("echo $$"), second);
}

#[test]
fn tr_15_exit_closes_one_tab_and_the_rest_continue() {
    let mut s = server("tr15b");
    let mut a = attach(&s, hello(100, 30));
    let first = a.value("echo $$");
    a.prefix("c");
    a.wait_bar(" 2 ");
    a.keys("exit\r");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell *\n");
    assert_eq!(a.value("echo $$"), first);
    a.keys("exit\r");
    assert_eq!(a.wait_end(), ServerMsg::Exited);
    assert!(s.child.wait().unwrap().success());
}

#[test]
fn fr_21_fr_27_fr_28_reload_keeps_panes_and_bad_config_keeps_old_keys() {
    let s = server("fr28");
    let mut a = attach(&s, hello(100, 40));
    let pid = a.value("echo $$");
    write_config(
        &s.dir,
        "[sidebar]\nvisible = false\n[keys]\nnew_tab = \"t\"\n",
    );
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.prefix("?");
    a.wait_for("ctrl+b t          new tab");
    a.keys("x");
    a.prefix("t");
    a.wait_bar(" 2 ");
    a.prefix("c");
    a.wait_bar("c is not bound");
    write_config(&s.dir, "[sidebar]\nvisible = false\n[keys]\nnew_tab = \n");
    a.prefix("R");
    a.wait_bar("line 4");
    a.prefix("t");
    a.wait_bar(" 3 ");
    a.prefix("1");
    a.settle();
    assert_eq!(a.value("echo $$"), pid);
}

#[test]
fn sr_21_config_writable_by_group_is_ignored() {
    let d = dir("sr21");
    write_config(&d, "[sidebar]\nvisible = false\n[keys]\nnew_tab = \"t\"\n");
    std::fs::set_permissions(
        d.join("muster/config.toml"),
        std::fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    let child = spawn(&d);
    let sock = socket_path(&d);
    while UnixStream::connect(&sock).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let s = Server { dir: d, child };
    let mut a = attach(&s, hello(100, 30));
    a.wait_bar("config ignored");
    a.prefix("t");
    a.wait_for("Dark (Mint) *");
    a.keys("j\r");
    a.wait_bar("theme not saved");
    assert!(a.text().contains('│'));
}

#[test]
fn tr_07_prefix_twice_sends_it_once() {
    let s = server("tr07");
    let mut a = attach(&s, hello(100, 30));
    a.keys("cat -v\r");
    a.settle();
    a.keys("\x02\x02\x02\x02\r");
    a.wait_for("^B^B");
    assert!(!a.text().contains("^B^B^B"));
}

#[test]
fn tr_11_wheel_scrolls_back_and_a_key_returns() {
    let s = server("tr11");
    let mut a = attach(&s, hello(100, 12));
    a.keys("clear; seq -f 'row%g' 1 60\r");
    a.wait_for("row60");
    assert!(!a.text().contains("row45"));
    for _ in 0..4 {
        a.keys("\x1b[<64;10;5M");
    }
    a.wait_for("row45");
    assert!(a.text().contains("↑ 12/") && !a.text().contains("row60"));
    a.keys("\x1b[<65;10;5M");
    a.settle();
    assert!(a.text().contains("↑ 9/"));
    a.keys(" ");
    a.wait_for("row60");
}

#[test]
fn tr_11_shift_page_keys_scroll_and_never_reach_the_shell() {
    let s = server("tr11keys");
    let mut a = attach(&s, hello(100, 12));
    a.keys("clear; seq -f 'row%g' 1 60; cat -v\r");
    a.wait_for("row60");
    a.keys("\x1b[5;2~");
    a.wait_for("↑ 10/");
    a.keys("\x1b[1;2F");
    a.wait_for("row60");
    a.keys("ok\r");
    a.wait_for("ok\nok");
    assert!(!a.text().contains("^["));
}

#[test]
fn tr_11_wheel_scrolls_the_pane_under_the_pointer_and_keeps_the_focus() {
    let s = server("tr11under");
    let mut a = attach(&s, hello(100, 12));
    a.keys("clear; seq -f 'row%g' 1 60\r");
    a.wait_for("row60");
    a.prefix("v");
    a.wait_for("│");
    let right = a.value("echo $$");
    a.keys("\x1b[<64;10;5M");
    a.wait_for("↑ 3/");
    assert_eq!(a.value("echo $$"), right);
    assert!(a.text().contains("↑ 3/"));
}

#[test]
fn fr_08_a_selection_held_past_the_edge_keeps_scrolling() {
    let d = dir("fr08edge");
    let s = server_with("fr08edge", &clip_config(&d, ""));
    let mut a = attach(&s, hello(100, 12));
    a.keys("clear; seq -f 'row%g' 1 60\r");
    a.wait_for("row60");
    // Columns past the sidebar; row 1 is the tab row, above the pane.
    a.keys("\x1b[<0;30;5M\x1b[<32;30;1M");
    a.wait_for("row20");
    a.keys("\x1b[<0;30;1m");
    let text = wait_file(&d.join("clip"));
    assert!(
        text.contains("row20\n") && text.contains("row50\n"),
        "{text}"
    );
    a.settle();
    let stopped = a.text();
    a.settle();
    assert_eq!(a.text(), stopped);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn tr_11_wheel_goes_to_a_full_screen_program() {
    let s = server("tr11b");
    let mut a = attach(&s, hello(100, 13));
    a.keys("seq -f 'row%g' 1 200 | less\r");
    a.wait_for("row10");
    a.keys("\x1b[<65;10;5M\x1b[<65;10;5M");
    a.wait_for("row16");
    assert!(!a.text().contains("row1\n"));
}

#[test]
fn workspace_menu_creates_immediately() {
    let s = server_with("ws-menu", "");
    let mut a = attach(&s, hello(100, 30));
    a.wait_for("WORKSPACES");
    a.keys("\x1b[<2;5;2M\x1b[<2;5;2m");
    a.wait_for("New workspace");
    a.keys("\x1b[<0;9;6M\x1b[<0;9;6m");
    a.wait_for(" ws 2");
    assert!(list(&s).contains("ws 2 (current)"));
}

#[test]
fn fr_09_sidebar_lists_workspaces_and_a_click_selects() {
    let s = server_with("fr09", "");
    let mut a = attach(&s, hello(100, 30));
    assert_eq!(a.value("stty size"), "28 76");
    a.prefix("c");
    a.wait_bar(" 2 ");
    let side = |a: &Client, y: usize| a.screen[y].chars().take(23).collect::<String>();
    assert!(side(&a, 0).starts_with(" WORKSPACES"));
    assert!(a.screen[29].contains("Ctrl+B  ? Help"));
    assert!(!a.text().contains("AGENTS"));
    assert!(side(&a, 1).starts_with("› main") && side(&a, 1).ends_with(" 2 "));
    assert!(side(&a, 2).trim().is_empty() && side(&a, 3).starts_with(" + workspace"));
    a.keys("\x1b[<0;5;1M\x1b[<0;5;1m\x1b[<0;5;4M\x1b[<0;5;4m");
    a.wait_for(" ws 2");
    assert_eq!(
        list(&s),
        "main\n  1 shell\n  2 shell *\nws 2 (current)\n  1 shell *\n"
    );
    assert!(side(&a, 2).ends_with(" 1 ") && side(&a, 4).starts_with(" + workspace"));
    a.keys("\x1b[<0;5;2M\x1b[<0;5;2m");
    a.settle();
    assert!(list(&s).starts_with("main (current)"));
    std::thread::sleep(Duration::from_millis(500));
    a.keys("\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<0;5;3M\x1b[<0;5;3m");
    a.wait_bar("rename workspace");
    a.keys("\x7f\x7f\x7f\x7fapi\r");
    a.wait_for(" api");
    assert!(list(&s).contains("api (current)"));
    a.keys("\x1b[<0;24;10M\x1b[<32;40;10M\x1b[<0;40;10m");
    a.settle();
    assert_eq!(a.value("stty size"), "28 60");
    a.keys("\x1b[<0;40;10M\x1b[<32;2;10M\x1b[<32;999;10M\x1b[<0;999;10m");
    a.settle();
    assert_eq!(a.value("stty size"), "28 60");
    a.prefix("b");
    a.settle();
    assert_eq!(a.value("stty size"), "29 100");
}

#[test]
fn fr_04_a_phone_sized_screen_packs_tabs_and_marks_the_hidden_ones() {
    let s = server_with("fr04phone", "");
    let mut a = attach(&s, hello(83, 20));
    assert_eq!(a.value("stty size"), "19 83");
    a.send(ClientMsg::Resize { cols: 84, rows: 20 });
    a.settle();
    assert_eq!(a.value("stty size"), "19 60");
    a.send(ClientMsg::Resize { cols: 40, rows: 20 });
    a.settle();
    for n in 2..=5 {
        a.prefix("c");
        a.wait_bar(&format!(" {n} shell "));
        // A prompt arriving after we switch tabs is background activity.
        // Wait for this shell so the test measures idle tab widths.
        a.wait_for("$");
    }
    let row = |a: &Client| a.screen[0].clone();
    assert!(
        row(&a).starts_with("‹ ") && row(&a).contains(" 5 shell "),
        "{}",
        row(&a)
    );
    assert!(row(&a).ends_with(" main") && !row(&a).contains("3 shell"));
    a.prefix("1");
    a.settle();
    assert!(
        row(&a).starts_with("  1 shell") && row(&a).contains("› +"),
        "{}",
        row(&a)
    );
    a.prefix("3");
    a.settle();
    assert!(row(&a).starts_with("‹ ") && row(&a).contains("3 shell  ›"));
    a.keys("\x1b[<0;1;1M\x1b[<0;1;1m");
    a.settle();
    assert!(list(&s).contains("  1 shell *"), "{}", list(&s));
    // Each click advances to the first hidden tab. Read the updated target
    // because activity marks can change the width of the preceding tabs.
    for expected in [3, 4] {
        let more = row(&a).chars().position(|c| c == '›').unwrap() + 1;
        a.keys(&format!("\x1b[<0;{more};1M\x1b[<0;{more};1m"));
        a.settle();
        assert!(
            list(&s).contains(&format!("  {expected} shell *")),
            "{}",
            list(&s)
        );
        assert!(!a.bar().contains("rename tab"));
    }
    a.prefix("3");
    a.settle();
    a.prefix("T");
    a.wait_bar("rename tab");
    a.keys("\x7f\x7f\x7f\x7f\x7fa-very-long-production-name\r");
    a.settle();
    assert!(row(&a).contains(" 3 a-very-long-"), "{}", row(&a));
    assert!(row(&a).ends_with(" main"), "{}", row(&a));
    a.send(ClientMsg::Resize { cols: 22, rows: 20 });
    a.settle();
    assert!(row(&a).contains(" 3 a-very-long-p"), "{}", row(&a));
}

#[test]
fn fr_04_every_tab_ends_with_an_edge() {
    let s = server("fr04edge");
    let mut a = attach(&s, hello(100, 30));
    for n in 2..=3 {
        a.prefix("c");
        a.wait_bar(&format!(" {n} shell "));
    }
    let row = a.screen[0].clone();
    let parts: Vec<&str> = row.split('┃').collect();
    assert_eq!(parts.len(), 4, "{row}");
    for (i, part) in parts.iter().take(3).enumerate() {
        assert!(part.trim().ends_with(&format!("{} shell", i + 1)), "{row}");
    }
    assert!(parts[3].starts_with("  +  "), "{row}");
}

#[test]
fn fr_04_tab_row_click_selects_and_plus_opens_a_tab() {
    let s = server("fr04row");
    let mut a = attach(&s, hello(100, 30));
    let first = a.value("echo $$");
    assert!(
        a.screen[0].starts_with("  1 shell   ┃"),
        "{:?}",
        a.screen[0]
    );
    let plus = a.screen[0].chars().position(|c| c == '+').unwrap() + 1;
    a.keys(&format!("\x1b[<0;{plus};1M\x1b[<0;{plus};1m"));
    a.wait_bar("  2 shell   ");
    assert_ne!(a.value("echo $$"), first);
    a.keys("\x1b[<0;4;1M\x1b[<0;4;1m");
    a.settle();
    assert_eq!(a.value("echo $$"), first);
    assert_eq!(list(&s), "main (current)\n  1 shell *\n  2 shell\n");

    a.keys("\x1b[<0;4;1M\x1b[<0;4;1m\x1b[<0;4;1M\x1b[<0;4;1m");
    a.wait_bar("rename tab");
    a.keys("notes\r");
    a.wait_bar(" 1 notes ");
    assert_eq!(list(&s), "main (current)\n  1 notes *\n  2 shell\n");

    a.keys("\x1b[<0;4;1M\x1b[<0;4;1m\x1b[<0;4;1M\x1b[<0;4;1m");
    a.wait_bar("Esc exits");
    a.keys("zzz\x1b");
    a.settle();
    a.keys("\x1b[<0;4;1M\x1b[<0;4;1m\x1b[<0;4;1M\x1b[<0;4;1m");
    a.wait_bar("rename tab");
    a.keys("yyy");
    std::thread::sleep(Duration::from_millis(450));
    a.keys("\x1b[<0;50;9M\x1b[<0;50;9m");
    a.settle();
    assert!(!a.bar().contains("rename tab"), "{}", a.bar());
    assert_eq!(list(&s), "main (current)\n  1 notes *\n  2 shell\n");

    a.keys("\x1b[<2;15;1M\x1b[<2;15;1m");
    a.wait_for("Rename tab");
    assert!(a.screen[1].contains("╭──") && a.screen[8].contains("──╯"));
    assert!(a.text().contains("Move left") && a.text().contains("Close tab"));
    assert_eq!(list(&s), "main (current)\n  1 notes\n  2 shell *\n");
    a.keys("\x1b");
    a.settle();
    assert!(!a.text().contains("Close tab"));
    a.keys("\x1b[<2;15;1M\x1b[<2;15;1m");
    a.wait_for("Close tab");
    a.keys("\x1b[<0;17;4M\x1b[<0;17;4m");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell *\n  2 notes\n");
    a.keys("\x1b[<2;4;1M\x1b[<2;4;1m");
    a.wait_for("Close tab");
    a.keys("\x1b[<35;8;7M\r");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 notes *\n");
    a.prefix("c");
    a.wait_bar(" 2 shell ");
    a.prefix("1");
    a.settle();

    a.keys("cat -v\r");
    a.settle();
    a.keys("\x1b[<0;60;1M\x1b[<0;60;1m\x1b[<64;60;1M");
    a.settle();
    assert!(!a.text().contains("^["), "{}", a.text());
    a.send(ClientMsg::Resize { cols: 100, rows: 5 });
    a.settle();
    assert!(!a.screen[0].contains(" + "), "{:?}", a.screen[0]);
}

#[test]
fn sr_04_mouse_and_paste_in_the_sidebar_never_reach_a_pane() {
    let s = server_with("sr04b", "");
    let mut a = attach(&s, hello(100, 30));
    a.keys("cat -v\r");
    a.settle();
    a.keys("\x1b[<0;3;9M\x1b[<0;3;9m\x1b[<0;999;999M\x1b[<64;2;2M");
    a.keys("ok\r");
    a.wait_for("│ok\n");
    a.settle();
    assert_eq!(a.text().matches("│ok").count(), 2);
    assert!(!a.text().contains("[<") && !a.text().contains("^["));
}

fn clip_config(d: &std::path::Path, extra: &str) -> String {
    format!(
        "clipboard = [\"/bin/sh\", \"-c\", \"cat > '{}'\"]\n{extra}[sidebar]\nvisible = false\n",
        d.join("clip").display()
    )
}

fn wait_file(path: &std::path::Path) -> String {
    let start = Instant::now();
    loop {
        if let Some(t) = std::fs::read_to_string(path).ok().filter(|t| !t.is_empty()) {
            return t;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{} never written",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn fr_06_fr_07_search_scrollback_and_copy_to_the_clipboard() {
    let d = dir("fr07");
    let s = server_with("fr07", &clip_config(&d, ""));
    let mut a = attach(&s, hello(100, 12));
    a.keys("clear; seq -f 'needle-%g here' 1 80\r");
    a.wait_for("needle-80");
    a.prefix("[");
    a.wait_bar("copy:");
    a.keys("/needle-7 \r");
    a.wait_for("needle-7 here");
    a.keys("v$y");
    a.wait_bar("copied 13 characters");
    assert_eq!(wait_file(&d.join("clip")), "needle-7 here");
    a.wait_for("needle-80");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn sr_08_pane_clipboard_write_follows_the_config_and_read_is_denied() {
    let d = dir("sr08");
    let s = server_with("sr08", &clip_config(&d, "osc52_write = true\n"));
    let mut a = attach(&s, hello(100, 12));
    a.keys("printf '\\033]52;c;?\\007'; printf '\\033]52;c;ZnJvbS1wYW5l\\007'\r");
    a.wait_bar("clipboard request");
    assert!(!d.join("clip").exists());
    a.prefix("Y");
    assert_eq!(wait_file(&d.join("clip")), "from-pane");
    assert_eq!(a.value("echo still-here"), "still-here");

    let d2 = dir("sr08off");
    let s2 = server_with("sr08b", &clip_config(&d2, "osc52_write = false\n"));
    let mut b = attach(&s2, hello(100, 12));
    b.keys("printf '\\033]52;c;ZnJvbS1wYW5l\\007'; echo fin$((1+1))\r");
    b.wait_for("fin2");
    std::thread::sleep(Duration::from_millis(400));
    assert!(!d2.join("clip").exists() && !b.text().contains("clipboard request"));
    std::fs::remove_dir_all(&d).unwrap();
    std::fs::remove_dir_all(&d2).unwrap();
}

#[test]
fn fr_07_a_hung_clipboard_helper_does_not_freeze_the_interface() {
    let s = server_with(
        "fr07b",
        "clipboard = [\"/bin/sleep\", \"600\"]\n[sidebar]\nvisible = false\n",
    );
    let mut a = attach(&s, hello(100, 12));
    a.keys("echo some text\r");
    a.settle();
    a.prefix("[");
    a.wait_bar("copy:");
    a.keys("kv$y");
    a.wait_bar("copied");
    let start = Instant::now();
    assert_eq!(a.value("echo alive"), "alive");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn fr_05_split_focus_zoom_resize_close() {
    let s = server("fr05");
    let mut a = attach(&s, hello(100, 30));
    let left = a.value("echo $$");
    assert_eq!(a.value("stty size"), "29 100");
    a.prefix("v");
    a.wait_for("│");
    let right = a.value("echo $$");
    assert_ne!(left, right);
    assert_eq!(a.value("stty size"), "29 50");
    a.prefix("h");
    a.settle();
    assert_eq!(
        (a.value("echo $$"), a.value("stty size")),
        (left.clone(), "29 49".to_string())
    );
    a.prefix("-");
    a.wait_for("─");
    let below = a.value("echo $$");
    assert_eq!(a.value("stty size"), "14 49");
    assert_eq!(list(&s), "main (current)\n  1 shell (3 panes) *\n");
    a.prefix("z");
    a.settle();
    assert_eq!(a.value("stty size"), "29 100");
    assert!(!a.text().contains('│'));
    a.prefix("z");
    a.settle();
    assert_eq!(a.value("stty size"), "14 49");
    a.prefix("r");
    a.wait_bar("resize:");
    a.keys("lljq");
    a.settle();
    assert_eq!(a.value("stty size"), "13 59");
    a.prefix("k");
    a.settle();
    assert_eq!(a.value("echo $$"), left);
    a.prefix("l");
    a.settle();
    assert_eq!(a.value("echo $$"), right);
    a.prefix("\t");
    a.settle();
    assert_eq!(a.value("echo $$"), below);
    a.prefix("x");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell (2 panes) *\n");
    a.keys("exit\r");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell *\n");
    assert_eq!(
        (a.value("echo $$"), a.value("stty size")),
        (left, "29 100".to_string())
    );
}

#[test]
fn sr_03_a_process_inside_a_pane_cannot_reach_the_socket() {
    let s = server("sr03");
    let mut a = attach(&s, hello(100, 30));
    let bin = env!("CARGO_BIN_EXE_muster");
    let out = s.dir.join("out");
    a.keys(&format!("env -u MUSTER {bin} ls > {0}1 2>&1; (setsid env -u MUSTER {bin} ls > {0}2 2>&1 &); (setsid env -u MUSTER {bin} kill-server > {0}3 2>&1 &); {bin} ls > {0}4 2>&1; sleep 1; echo fin$((1+1))\r", out.display()));
    a.wait_for("fin2");
    for n in 1..=2 {
        let text = std::fs::read_to_string(format!("{}{n}", out.display())).unwrap();
        assert!(
            text.starts_with("muster: ") && !text.contains("main") && !text.contains("shell"),
            "{n}: {text}"
        );
    }
    let told = std::fs::read_to_string(format!("{}4", out.display())).unwrap();
    assert!(
        told.contains("inside its own panes") && !told.contains("main"),
        "{told}"
    );
    assert_eq!(list(&s), "main (current)\n  1 shell *\n");
    assert_eq!(a.value("echo alive"), "alive");
}

#[test]
fn fr_10_fr_11_fr_12_fr_13_status_marks_jump_and_bell() {
    let s = server_with("fr10", "");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("c");
    a.wait_bar(" 2 ");
    a.keys("printf '\\033]7717;state=working\\007'\r");
    a.wait_bar("● 2");
    assert!(a.screen[1].chars().take(23).any(|c| c == '●'));
    assert_eq!(a.bells, 0);
    a.keys("clear; (sleep 1; printf '\\033]7717;state=blocked\\007SECRET-OUTPUT') &\r");
    a.prefix("1");
    a.wait_bar("waiting for you: shell");
    assert_eq!(a.bells, 1);
    assert!(!a.bar().contains("SECRET") && !a.text().contains("SECRET-OUTPUT"));
    assert_eq!(
        list(&s),
        "main (current)\n  1 shell *\n  2 shell [blocked]\n"
    );
    a.prefix("o");
    a.wait_for("SECRET-OUTPUT");
    assert_eq!(
        list(&s),
        "main (current)\n  1 shell\n  2 shell [blocked] *\n"
    );
    a.prefix("o");
    a.settle();
    a.keys("printf '\\033]7717;state=done\\007'\r");
    a.wait_bar("✓ 2");
    a.keys("printf '\\033]7717;state=root\\007\\033]7717;state=blocked;x\\007'\r");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell\n  2 shell *\n");
    a.prefix("1");
    a.prefix("o");
    a.wait_bar("no session is waiting");
    assert_eq!(a.bells, 1);
}

fn setup(home: &std::path::Path, answer: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_muster"))
        .args(["setup", "claude"])
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(answer.as_bytes());
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn fr_16_setup_shows_the_diff_and_writes_only_after_yes() {
    let home = dir("fr16");
    let settings = home.join(".claude/settings.json");
    let script = home.join(".config/muster/claude-status.sh");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(&settings, "{\"model\": \"keep-me\"}\n").unwrap();
    for answer in ["n\n", "\n", "", "maybe\n"] {
        let out = setup(&home, answer);
        assert!(
            out.contains("+     \"Stop\": [") && out.contains("Nothing was changed."),
            "{out}"
        );
        assert_eq!(
            std::fs::read_to_string(&settings).unwrap(),
            "{\"model\": \"keep-me\"}\n"
        );
        assert!(!script.exists());
    }
    let out = setup(&home, "y\n");
    assert!(
        out.contains("Write these changes?") && out.contains("Done."),
        "{out}"
    );
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(text.contains("\"model\": \"keep-me\"") && text.contains("claude-status.sh' blocked"));
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/settings.json.before-muster")).unwrap(),
        "{\"model\": \"keep-me\"}\n"
    );
    assert_eq!(
        std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(setup(&home, "y\n").contains("already set up"));
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), text);

    let matcher = "\"matcher\": \"permission_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input\"";
    assert!(text.contains(matcher));
    let legacy = format!(
        "{{\"hooks\":{{\"Notification\":[{{\"hooks\":[{{\"type\":\"command\",\"command\":\"sh '{}' blocked\"}}]}},{{\"matcher\":\"idle_prompt\",\"hooks\":[{{\"type\":\"command\",\"command\":\"mine\"}}]}}]}}}}",
        script.display()
    );
    std::fs::write(&settings, &legacy).unwrap();
    assert!(setup(&home, "n\n").contains(matcher));
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), legacy);
    assert!(setup(&home, "y\n").contains("Done."));
    let upgraded = std::fs::read_to_string(&settings).unwrap();
    assert_eq!(upgraded.matches(matcher).count(), 1);
    assert_eq!(upgraded.matches("claude-status.sh' blocked").count(), 2);
    assert!(
        upgraded.contains("\"matcher\": \"idle_prompt\"")
            && upgraded.contains("\"command\": \"mine\"")
    );
    assert!(setup(&home, "y\n").contains("already set up"));

    let real = home.join("real.json");
    std::fs::write(&real, "{}\n").unwrap();
    std::fs::remove_file(&settings).unwrap();
    std::os::unix::fs::symlink(&real, &settings).unwrap();
    assert_eq!(setup(&home, "y\n"), "");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "{}\n");
    assert!(
        std::fs::symlink_metadata(&settings)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    std::fs::remove_file(&settings).unwrap();
    std::fs::write(&settings, "{ broken").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_muster"))
        .args(["setup", "claude"])
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("line 1"));
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), "{ broken");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn fr_13_the_installed_hook_script_sets_the_status_from_a_child_without_a_terminal() {
    let s = server("fr13");
    let mut a = attach(&s, hello(100, 30));
    let script = s.dir.join("status.sh");
    std::fs::write(
        &script,
        include_str!("../src/setup.rs")
            .split("r#\"")
            .nth(1)
            .unwrap()
            .split("\"#")
            .next()
            .unwrap(),
    )
    .unwrap();
    let hook = |state: &str, env: &str| {
        format!(
            "{env} python3 -c \"import subprocess; subprocess.run(['sh', '{}', '{state}'], start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)\"",
            script.display()
        )
    };
    a.keys(&format!("{}; echo fin$((1+1))\r", hook("blocked", "")));
    a.wait_for("fin2");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell [blocked] *\n");
    a.keys(&format!("{}; echo end$((1+1))\r", hook("done", "MUSTER=")));
    a.wait_for("end2");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell [blocked] *\n");
}

fn ssh_server(name: &str, extra: &str) -> Server {
    let d = dir(name);
    std::fs::create_dir_all(d.join(".ssh")).unwrap();
    std::fs::write(d.join(".ssh/config"), "Host web1 db-prod\n  HostName 10.0.0.1\nHost *.corp\nHost -oProxyCommand=touch${IFS}pwned\n").unwrap();
    let fake = d.join("fake-ssh");
    std::fs::write(&fake, "#!/bin/sh\necho \"FAKE-SSH $# args: $*\"\necho \"$*\" >> \"$HOME/ssh-args\"\nexec /bin/sh\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = format!(
        "ssh = \"{}\"\nclipboard = [\"/bin/sh\", \"-c\", \"cat > '{}'\"]\n{extra}[sidebar]\nvisible = false\n[hosts.db-prod]\nproduction = true\n",
        fake.display(),
        d.join("clip").display()
    );
    write_config(&d, &config);
    let child = spawn(&d);
    while UnixStream::connect(socket_path(&d)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    Server { dir: d, child }
}

#[test]
fn fr_17_fr_18_fr_19_host_picker_disconnect_reconnect_and_production_mark() {
    let s = ssh_server("fr17", "");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("s");
    a.wait_for("ssh to:");
    assert!(a.text().contains("web1") && a.text().contains("db-prod  PROD"));
    assert!(!a.text().contains("corp") && !a.text().contains("Proxy"));
    a.keys("db\r");
    a.wait_for("FAKE-SSH 2 args: -- db-prod");
    a.wait_bar("2 PROD db-prod");
    assert!(a.screen[1].ends_with(" PROD db-prod"), "{:?}", a.screen[1]);
    assert_eq!(list(&s), "main (current)\n  1 shell\n  2 db-prod *\n");

    a.keys("exit\r");
    a.wait_for("disconnected from db-prod: r reconnects, x closes");
    assert_eq!(
        list(&s),
        "main (current)\n  1 shell\n  2 db-prod [disconnected] *\n"
    );
    a.keys("lost 123 keys");
    a.settle();
    assert!(!a.text().contains("lost 123"));
    a.keys("r");
    a.wait_for("FAKE-SSH 2 args: -- db-prod");
    a.settle();
    assert!(!a.text().contains("disconnected"));
    assert_eq!(a.value("echo back"), "back");
    assert_eq!(
        std::fs::read_to_string(s.dir.join("ssh-args")).unwrap(),
        "-- db-prod\n-- db-prod\n"
    );

    a.keys("exit\r");
    a.wait_for("disconnected from db-prod");
    a.keys("x");
    a.settle();
    assert_eq!(list(&s), "main (current)\n  1 shell *\n");
    assert!(!s.dir.join("pwned").exists());
}

#[test]
fn sr_08_clipboard_writes_from_an_ssh_pane_are_off_unless_the_host_allows_them() {
    let osc = "printf '\\033]52;c;cmVtb3Rl\\007'; echo fin$((1+1))\r";
    let s = ssh_server("sr08ssh", "osc52_write = true\n");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("s");
    a.wait_for("ssh to:");
    a.keys("web\r");
    a.wait_for("FAKE-SSH");
    a.keys(osc);
    a.wait_for("fin2");
    std::thread::sleep(Duration::from_millis(400));
    a.prefix("Y");
    a.wait_bar("no clipboard request");
    assert!(!s.dir.join("clip").exists());

    let s2 = ssh_server(
        "sr08ok",
        "osc52_write = true\n[hosts.web1]\nclipboard = true\n",
    );
    let mut b = attach(&s2, hello(100, 30));
    b.prefix("s");
    b.wait_for("ssh to:");
    b.keys("web\r");
    b.wait_for("FAKE-SSH");
    b.keys(osc);
    b.wait_bar("clipboard request");
    b.prefix("Y");
    assert_eq!(wait_file(&s2.dir.join("clip")), "remote");
}

#[test]
fn fr_15_a_hidden_pane_that_prints_shows_an_activity_mark_that_fades() {
    let s = server_with("fr15", "");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("c");
    a.wait_bar(" 2 ");
    a.keys("(sleep 1; echo late-output) &\r");
    a.prefix("1");
    a.wait_bar("· 2");
    assert!(a.screen[1].chars().take(23).any(|c| c == '·'));
    let start = Instant::now();
    while a.bar().contains("· 2") {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "mark never faded"
        );
        a.pump(Duration::from_millis(100));
    }
    assert_eq!(a.bells, 0);
}

#[test]
fn fr_29_fr_25_swap_rename_pane_and_go_to_picker() {
    let s = server("fr29");
    let mut a = attach(&s, hello(100, 30));
    let left = a.value("echo $$");
    a.prefix("v");
    a.wait_for("│");
    let right = a.value("echo $$");
    assert_eq!(a.value("stty size"), "29 50");
    a.prefix("H");
    a.settle();
    assert_eq!(
        (a.value("echo $$"), a.value("stty size")),
        (right.clone(), "29 49".to_string())
    );
    a.prefix("l");
    a.settle();
    assert_eq!(a.value("echo $$"), left);
    a.prefix("P");
    a.keys("logs\r");
    a.wait_bar("1 logs");
    a.prefix("c");
    a.wait_bar(" 2 ");
    a.prefix("N");
    a.keys("other\r");
    a.wait_bar("other ");
    a.prefix("g");
    a.wait_for("go to:");
    assert!(
        a.text().contains("main / 1 logs / logs")
            && a.text().contains("main / 1 logs / shell")
            && a.text().contains("other / 1 shell")
    );
    a.keys("mlgs");
    a.settle();
    assert!(!a.text().contains("other / 1 shell"));
    a.keys("\r");
    a.wait_bar("main ");
    assert_eq!(a.value("echo $$"), left);
    assert_eq!(
        list(&s),
        "main (current)\n  1 logs (2 panes) *\n  2 shell\nother\n  1 shell *\n"
    );
}

#[test]
fn fr_08_dragging_a_border_resizes_and_dragging_in_a_pane_copies() {
    let d = dir("fr08");
    let s = server_with("fr08", &clip_config(&d, ""));
    let mut a = attach(&s, hello(100, 30));
    a.prefix("v");
    a.wait_for("│");
    assert_eq!(a.value("stty size"), "29 50");
    a.keys("\x1b[<0;50;10M\x1b[<32;40;10M\x1b[<32;31;12M\x1b[<0;31;12m");
    a.settle();
    assert_eq!(a.value("stty size"), "29 69");
    a.keys("clear; echo pick-this-text\r");
    a.wait_for("pick-this-text\n");
    let row = a
        .screen
        .iter()
        .position(|l| l.ends_with("pick-this-text") && !l.contains("echo"))
        .unwrap()
        + 1;
    a.keys(&format!(
        "\x1b[<0;32;{row}M\x1b[<32;40;{row}M\x1b[<0;40;{row}m"
    ));
    assert_eq!(wait_file(&d.join("clip")), "pick-this");
    std::fs::remove_dir_all(&d).unwrap();
}

fn muster(d: &std::path::Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_muster"))
        .args(args)
        .env("XDG_RUNTIME_DIR", d)
        .env("XDG_CONFIG_HOME", d)
        .env("XDG_STATE_HOME", d.join("state"))
        .env("HOME", d)
        .env("SHELL", "/bin/bash")
        .env_remove("MUSTER")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr),
    )
}

#[test]
fn fr_02_named_sessions_do_not_see_each_other() {
    let s = server("fr02");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("T");
    a.keys("only-in-default\r");
    a.wait_bar("only-in-default");
    let (ok, out) = muster(&s.dir, &["-s", "work", "ls"]);
    assert!(!ok && out.contains("no server"), "{out}");
    let mut other = Command::new(env!("CARGO_BIN_EXE_muster"))
        .args(["__server", "work"])
        .env("XDG_RUNTIME_DIR", &s.dir)
        .env("XDG_CONFIG_HOME", &s.dir)
        .env("XDG_STATE_HOME", s.dir.join("state"))
        .env("HOME", &s.dir)
        .env("SHELL", "/bin/bash")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let sock = muster_proto::session_socket(&s.dir, "work");
    while UnixStream::connect(&sock).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut stream = UnixStream::connect(&sock).unwrap();
    stream
        .write_all(&ClientMsg::Hello(hello(80, 24)).encode())
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        muster(&s.dir, &["-s", "work", "ls"]).1.trim(),
        "main (current)\n  1 shell *"
    );
    assert_eq!(
        muster(&s.dir, &["ls"]).1.trim(),
        "main (current)\n  1 only-in-default *"
    );
    for bad in ["../x", "A", "a/b", ""] {
        assert!(!muster(&s.dir, &["-s", bad, "ls"]).0, "{bad:?}");
    }
    assert!(muster(&s.dir, &["-s", "work", "kill-server"]).0);
    assert!(other.wait().unwrap().success());
    assert_eq!(a.value("echo still"), "still");
}

#[test]
fn fr_20_open_creates_the_tabs_of_a_workspace_file() {
    let s = ssh_server("fr20", "");
    let sub = s.dir.join("src dir");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(s.dir.join("muster/workspaces")).unwrap();
    let file = s.dir.join("muster/workspaces/api.toml");
    std::fs::write(&file, format!("name = \"API work\"\n[[tab]]\nname = \"code\"\ndir = \"{}\"\n[[tab]]\nhost = \"web1\"\n", sub.display())).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut a = attach(&s, hello(100, 30));
    a.settle();
    let (ok, out) = muster(&s.dir, &["open", "api"]);
    assert!(ok && out.contains("opened API work with 2 tabs"), "{out}");
    a.wait_bar("API work");
    assert_eq!(
        list(&s),
        "main\n  1 shell *\nAPI work (current)\n  1 code *\n  2 web1\n"
    );
    assert_eq!(a.value("pwd"), sub.display().to_string());
    assert_eq!(
        std::fs::read_to_string(s.dir.join("ssh-args")).unwrap(),
        "-- web1\n"
    );

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
    let (ok, out) = muster(&s.dir, &["open", "api"]);
    assert!(
        !ok && out.contains("not writable by group or others"),
        "{out}"
    );
    for (name, why) in [
        ("missing", "No such file"),
        ("../api", "lower-case"),
        ("API", "lower-case"),
    ] {
        let (ok, out) = muster(&s.dir, &["open", name]);
        assert!(!ok && out.contains(why), "{name}: {out}");
    }
    assert_eq!(list(&s).lines().count(), 5);
}

#[test]
fn fr_03_layout_comes_back_after_the_server_is_killed_and_not_after_a_clean_exit() {
    let mut s = ssh_server("fr03", "");
    let sub = s.dir.join("project");
    std::fs::create_dir_all(&sub).unwrap();
    let layout = s.dir.join("state/muster/default.layout.toml");
    {
        let mut a = attach(&s, hello(100, 30));
        a.keys(&format!("cd '{}'\r", sub.display()));
        a.prefix("T");
        a.keys("work \"tab\"\r");
        a.wait_bar("work \"tab\"");
        a.prefix("v");
        a.wait_for("│");
        a.prefix("-");
        a.wait_for("─");
        a.keys(&format!("cd '{}'\r", sub.display()));
        a.prefix("P");
        a.keys("saved-pane\r");
        a.prefix("s");
        a.wait_for("ssh to:");
        a.keys("web\r");
        a.wait_for("FAKE-SSH");
        a.prefix("N");
        a.keys("second\r");
        a.wait_bar("second ");
        let start = Instant::now();
        while !std::fs::read_to_string(&layout).is_ok_and(|t| {
            t.contains("second") && t.contains("project") && t.contains("saved-pane")
        }) {
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "layout never saved"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            std::fs::metadata(&layout).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(layout.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    s.child.kill().unwrap();
    s.child.wait().unwrap();
    let _ = std::fs::remove_file(socket_path(&s.dir));
    std::fs::write(s.dir.join("ssh-args"), "").unwrap();
    s.child = spawn(&s.dir);
    while UnixStream::connect(socket_path(&s.dir)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut b = attach(&s, hello(100, 30));
    b.wait_bar("main ");
    assert_eq!(
        list(&s),
        "main (current)\n  1 work \"tab\" (3 panes) *\n  2 web1 [disconnected]\nsecond\n  1 shell *\n"
    );
    b.wait_for("│");
    b.wait_for("─");
    assert_eq!(b.value("pwd"), sub.display().to_string());
    assert_eq!(std::fs::read_to_string(s.dir.join("ssh-args")).unwrap(), "");
    b.prefix("2");
    b.wait_for("disconnected from web1");
    b.keys("r");
    b.wait_for("FAKE-SSH 2 args: -- web1");

    b.prefix("D");
    b.prefix("D");
    assert_eq!(b.wait_end(), ServerMsg::Exited);
    s.child.wait().unwrap();
    assert!(!layout.exists());
}

#[test]
fn fr_26_scrollback_opens_in_the_editor_from_a_private_file_that_is_removed() {
    let s = server("fr26");
    let editor = s.dir.join("fake-editor");
    std::fs::write(&editor, "#!/bin/sh\ncp \"$1\" \"$HOME/seen\"\nstat -c %a \"$1\" > \"$HOME/mode\"\necho \"$1\" > \"$HOME/path\"\necho EDITOR-OPEN\nread line\n").unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut a = attach(&s, hello(100, 12));
    a.keys("clear; seq -f 'history-%g' 1 60\r");
    a.wait_for("history-60");
    a.prefix("e");
    a.wait_for("EDITOR-OPEN");
    a.wait_bar("2 scrollback");
    let seen = std::fs::read_to_string(s.dir.join("seen")).unwrap();
    assert!(
        seen.contains("history-1\nhistory-2\n") && seen.contains("history-60"),
        "{seen}"
    );
    assert_eq!(
        std::fs::read_to_string(s.dir.join("mode")).unwrap().trim(),
        "600"
    );
    let path = std::fs::read_to_string(s.dir.join("path")).unwrap();
    assert!(
        path.starts_with(s.dir.join("muster").to_str().unwrap())
            && std::path::Path::new(path.trim()).exists()
    );
    a.keys("\r");
    a.wait_for("history-60");
    a.settle();
    assert!(!std::path::Path::new(path.trim()).exists());
    assert_eq!(list(&s), "main (current)\n  1 shell *\n");
}

#[test]
fn tr_18_sr_11_ctrl_click_shows_the_whole_link_and_opens_it_only_on_yes() {
    let d = dir("tr18");
    let config = format!(
        "opener = [\"/bin/sh\", \"-c\", \"echo \\\"$0\\\" >> '{}'\"]\n[sidebar]\nvisible = false\n",
        d.join("opened").display()
    );
    let s = server_with("tr18s", &config);
    let mut a = attach(&s, hello(100, 30));
    let long = format!("https://example.com/{}/end", "segment/".repeat(20));
    a.keys(&format!("clear; echo '{long}'; printf '\\033]8;;https://real.example/target\\007friendly text\\033]8;;\\007\\n'\r"));
    a.wait_for("friendly text\n");
    let row = a
        .screen
        .iter()
        .position(|l| l.starts_with("friendly text"))
        .unwrap()
        + 1;
    a.keys(&format!("\x1b[<0;3;{row}M\x1b[<0;3;{row}m"));
    a.settle();
    assert!(!a.text().contains("open this link?"));
    a.keys(&format!("\x1b[<16;3;{row}M"));
    a.wait_for("open this link?");
    assert!(a.text().contains("https://real.example/target"));
    assert!(a.text().contains("site: real.example"));
    a.keys("n");
    a.settle();
    assert!(!d.join("opened").exists() && !a.text().contains("open this link?"));
    a.keys("\x1b[<16;30;2M");
    a.wait_for("open this link?");
    let shown: String = a.screen.iter().map(|l| l.trim()).collect();
    assert!(shown.contains(&long), "{shown}");
    a.keys("y");
    assert_eq!(wait_file(&d.join("opened")).trim(), long);
    std::fs::remove_dir_all(&d).unwrap();
}

// The server only includes the fault injector with debug assertions.
// The server's TR-13 unit test exercises the panic guard in both profiles.
#[cfg(debug_assertions)]
#[test]
fn tr_13_an_injected_parser_fault_closes_one_pane_and_the_others_continue() {
    let s = server("tr13");
    let mut a = attach(&s, hello(100, 30));
    let first = a.value("echo $$");
    a.prefix("v");
    a.wait_for("│");
    a.prefix("c");
    a.wait_bar(" 2 ");
    let other_tab = a.value("echo $$");
    a.prefix("1");
    a.settle();
    assert_eq!(
        list(&s),
        "main (current)\n  1 shell (2 panes) *\n  2 shell\n"
    );
    a.keys("printf 'INJECT\\055\\055FAULT\\n'\r");
    let start = Instant::now();
    while list(&s) != "main (current)\n  1 shell *\n  2 shell\n" {
        assert!(start.elapsed() < Duration::from_secs(10), "{}", list(&s));
        a.pump(Duration::from_millis(50));
    }
    assert_eq!(a.value("echo $$"), first);
    a.prefix("2");
    a.settle();
    assert_eq!(a.value("echo $$"), other_tab);
}

#[test]
fn tr_04_full_screen_programs_draw_take_keys_and_give_the_screen_back() {
    let s = server("tr04");
    let mut a = attach(&s, hello(100, 21));
    std::fs::write(
        s.dir.join("notes.txt"),
        (1..=200)
            .map(|i| format!("text line {i}\n"))
            .collect::<String>(),
    )
    .unwrap();
    a.keys("clear; echo before-the-program\r");
    a.wait_for("before-the-program\n");

    a.keys("vim -u NONE -n notes.txt\r");
    a.wait_for("text line 17");
    assert!(!a.text().contains("before-the-program"));
    a.keys("Gotyped in vim\x1b:w\r");
    a.wait_for("written");
    a.keys("gg/line 150\r");
    a.wait_for("text line 150");
    a.send(ClientMsg::Resize { cols: 70, rows: 12 });
    a.settle();
    assert_eq!(a.screen.len(), 12);
    assert!(a.text().contains("text line 150"));
    a.keys(":q\r");
    a.wait_for("before-the-program");
    assert!(
        std::fs::read_to_string(s.dir.join("notes.txt"))
            .unwrap()
            .ends_with("typed in vim\n")
    );

    a.keys("less notes.txt\r");
    a.wait_for("text line 5");
    a.keys("G");
    a.wait_for("typed in vim");
    a.keys("q");
    a.wait_for("before-the-program");

    a.keys("MANPAGER=less man true\r");
    a.wait_for("TRUE(1)");
    a.keys("q");
    a.wait_for("before-the-program");
    assert_eq!(a.value("echo shell-is-back"), "shell-is-back");
}

#[test]
fn tr_10_stalled_pane_rejects_a_whole_paste_and_recovers() {
    let s = server("stalled");
    let mut a = attach(&s, hello(100, 24));
    a.keys("stty raw -echo; echo ready$((1+1)); while ! test -f resume; do sleep .05; done; head -c $((9*1024*1024)) | wc -c; stty sane\r");
    a.wait_for("ready2");
    for byte in *b"ab" {
        a.keys("\x1b[200~");
        for _ in 0..9 {
            a.send(ClientMsg::Input(vec![byte; 1 << 20]));
        }
        a.keys("\x1b[201~");
    }
    a.wait_bar("input dropped");
    a.prefix("c");
    assert_eq!(a.value("echo live"), "live");
    std::fs::write(s.dir.join("resume"), "").unwrap();
    a.prefix("1");
    a.wait_for("9437184");
    a.settle();
    assert_eq!(a.value("echo recovered"), "recovered");
}

#[test]
fn tr_10_a_sixteen_megabyte_paste_arrives_intact() {
    let s = server("tr10b");
    let mut a = attach(&s, hello(80, 24));
    a.keys("stty -echo; wc -c; stty echo\r");
    std::thread::sleep(Duration::from_millis(300));
    let line = format!("{}\n", "b".repeat(127));
    let mut paste = b"\x1b[200~".to_vec();
    paste.extend(line.repeat((16 << 20) / 128).into_bytes());
    paste.extend(b"\x1b[201~");
    for chunk in paste.chunks(1 << 20) {
        a.send(ClientMsg::Input(chunk.to_vec()));
    }
    a.keys("\x04");
    let start = Instant::now();
    while !a.text().contains("16777216") {
        assert!(start.elapsed() < Duration::from_secs(120), "{}", a.text());
        a.pump(Duration::from_millis(100));
    }
}

#[test]
fn sr_27_doctor_reports_modes_config_clipboard_and_ssh_warnings() {
    let s = ssh_server(
        "sr27",
        "osc52_write = false\n[hosts.web1]\nclipboard = true\n",
    );
    std::fs::write(
        s.dir.join(".ssh/config"),
        "Host web1\nHost *\n  ForwardAgent yes\n",
    )
    .unwrap();
    let _a = attach(&s, hello(80, 24));
    std::thread::sleep(Duration::from_millis(300));
    let (ok, out) = muster(&s.dir, &["doctor"]);
    assert!(ok, "{out}");
    for want in [
        "ok    socket directory:",
        "mode 0700",
        "ok    socket:",
        "mode 0600",
        "server for session default is running",
        "is yours and reads without errors",
        "local programs may request a copy: no",
        "SSH hosts that may request a copy: none",
        "fake-ssh -- <host>",
        "warn  ssh: agent forwarding is on for Host *",
        "not a sandbox",
    ] {
        assert!(out.contains(want), "missing {want:?} in:\n{out}");
    }
    std::fs::set_permissions(s.dir.join("muster"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(
        s.dir.join("muster/config.toml"),
        std::fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    let (ok, out) = muster(&s.dir, &["doctor"]);
    assert!(
        !ok && out.contains("FAIL  socket directory:")
            && out.contains("has mode 0755, expected 0700")
            && out.contains("FAIL  config is ignored"),
        "{out}"
    );
    std::fs::set_permissions(s.dir.join("muster"), std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn tr_20_doctor_says_when_the_server_is_older_than_the_binary() {
    let s = server("tr20doctor");
    let (_, out) = muster(&s.dir, &["doctor"]);
    assert!(
        out.contains("ok    server for session default is running"),
        "{out}"
    );
    let copy = s.dir.join("muster-new");
    std::fs::copy(env!("CARGO_BIN_EXE_muster"), &copy).unwrap();
    let out = Command::new(&copy)
        .arg("doctor")
        .env("XDG_RUNTIME_DIR", &s.dir)
        .env("XDG_CONFIG_HOME", &s.dir)
        .env("HOME", &s.dir)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.contains(
            "warn  server for session default was started before this muster was installed"
        ),
        "{out}"
    );
}

fn proc_field(pid: u32, file: &str, key: &str) -> u64 {
    let text = std::fs::read_to_string(format!("/proc/{pid}/{file}")).unwrap();
    text.lines()
        .find(|l| l.starts_with(key))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap()
}

fn cpu_ticks(pid: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let f: Vec<&str> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
}

/// Prints the numbers for TR-16 and NFR-4 to NFR-6. Run in a release build:
/// `cargo test --release -p muster --test pty nfr_measurements -- --ignored --nocapture`
#[test]
#[ignore]
fn nfr_measurements() {
    let d = dir("nfr");
    let sidebar = std::env::var_os("MUSTER_BENCH_SIDEBAR").is_some();
    write_config(&d, if sidebar { "" } else { PLAIN });
    if std::env::var_os("MUSTER_BENCH_INVENTORY").is_some() {
        std::fs::write(
            d.join("muster/inventory.yaml"),
            include_str!("../../../examples/inventory.example.yaml"),
        )
        .unwrap();
    }
    // Preserve the same PTY dimensions with the default sidebar and footer.
    let width = if sidebar { 144 } else { 120 };
    let height = if sidebar { 41 } else { 40 };
    let cold = Instant::now();
    let child = spawn(&d);
    while UnixStream::connect(socket_path(&d)).is_err() {
        assert!(cold.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_micros(200));
    }
    let s = Server { dir: d, child };
    let mut a = attach(&s, hello(width, height));
    while a.screen.is_empty() {
        assert!(cold.elapsed() < Duration::from_secs(10));
        a.pump(Duration::from_millis(1));
    }
    let cold_time = cold.elapsed();
    eprintln!("TR-16  cold start to first frame: {:?}", cold.elapsed());
    a.wait_for("$");
    drop(a);
    let mut warm = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let mut b = attach(&s, hello(width, height));
        while b.screen.is_empty() {
            assert!(t.elapsed() < Duration::from_secs(10));
            b.pump(Duration::from_millis(1));
        }
        warm.push(t.elapsed());
    }
    warm.sort();
    eprintln!(
        "TR-16  attach to a running server: median {:?}, slowest {:?}",
        warm[10], warm[19]
    );

    let mut a = attach(&s, hello(width, height));
    let statuses = std::env::var_os("MUSTER_BENCH_STATUS").is_some();
    if statuses {
        eprintln!("synthetic status hints enabled");
        a.keys("printf '\\033]7717;state=working\\007'\r");
        a.wait_bar("●");
    }
    a.keys("cat\r");
    a.settle();
    let mut lat = Vec::new();
    for i in 0..300 {
        let ch = (b'a' + (i % 26) as u8) as char;
        let before = a.text().matches(ch).count();
        let t = Instant::now();
        a.keys(&ch.to_string());
        while a.text().matches(ch).count() == before {
            a.pump(Duration::from_millis(5));
            assert!(t.elapsed() < Duration::from_secs(5), "no echo for {ch}");
        }
        lat.push(t.elapsed());
        if i % 60 == 59 {
            a.keys("\r");
            a.settle();
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    lat.sort();
    eprintln!(
        "NFR-4  key to echoed frame: median {:?}, 95th {:?}, slowest {:?}",
        lat[150], lat[285], lat[299]
    );
    a.keys("\x04");
    a.settle();

    for _ in 0..19 {
        a.prefix("c");
        if statuses {
            a.keys("printf '\\033]7717;state=blocked\\007'\r");
        }
        a.settle();
    }
    if statuses {
        assert_eq!(list(&s).matches("[blocked]").count(), 19);
    }
    assert_eq!(list(&s).lines().count(), 21);
    std::thread::sleep(Duration::from_secs(3));
    let (pid, hz) = (s.child.id(), 100.0);
    let (t0, c0) = (Instant::now(), cpu_ticks(pid));
    std::thread::sleep(Duration::from_secs(20));
    let used = (cpu_ticks(pid) - c0) as f64 / hz / t0.elapsed().as_secs_f64() * 100.0;
    eprintln!("NFR-5  server CPU with 20 quiet panes, client attached: {used:.2}% of one core");
    eprintln!(
        "NFR-6  server memory with 20 fresh panes: {} MiB",
        proc_field(pid, "status", "VmRSS:") / 1024
    );

    for n in 1..=20 {
        if n <= 9 {
            a.prefix(&n.to_string());
        } else {
            a.prefix("n");
        }
        a.keys(&format!("seq -f 'scrollback filler line number %.0f with some more text to make it longer' 1 12000 && echo FILLED-$(({n}+100))\r"));
        a.wait_for(&format!("FILLED-{}", n + 100));
    }
    let rss = proc_field(pid, "status", "VmRSS:") * 1024;
    eprintln!(
        "NFR-6  20 full scrollbacks at 120 columns: {} MiB",
        rss / 1024 / 1024
    );
    // Start the producers together, after every shell has reached the barrier.
    let gate = s.dir.join("go");
    for n in 1..=19 {
        a.prefix("n");
        a.keys(&format!("echo READY-$(({n}+100)); while ! test -f '{}'; do sleep .05; done; for i in {{1..100}}; do seq -f 'Compiling module %.0f [optimized] src/lib.rs' 1 50; sleep .025; done; echo DONE-$(({n}+100))\r",gate.display()));
        a.wait_for(&format!("READY-{}", n + 100));
    }
    a.prefix("n");
    a.keys("cat\r");
    a.settle();
    let start = Instant::now();
    std::fs::write(&gate, "").unwrap();
    let mut loaded = Vec::new();
    for i in 0..100 {
        if i % 10 == 0 {
            let (cols, rows) = if i % 20 == 0 {
                (width + 80, height + 20)
            } else {
                (width, height)
            };
            a.send(ClientMsg::Resize { cols, rows });
        }
        let marker = format!("ECHO-{i:03}");
        let t = Instant::now();
        a.keys(&format!("{marker}\r"));
        a.wait_for(&marker);
        loaded.push(t.elapsed());
        std::thread::sleep(Duration::from_millis(12));
    }
    loaded.sort();
    eprintln!(
        "19 log producers + echo pane, repeated resize: p95 {:?}, slowest {:?}",
        loaded[95], loaded[99]
    );
    for n in 1..=19 {
        a.prefix("n");
        a.wait_for(&format!("DONE-{}", n + 100));
    }
    eprintln!(
        "Concurrent logs: {:.0} lines/s including pacing and verification",
        95000.0 / start.elapsed().as_secs_f64()
    );
    if std::env::var_os("MUSTER_ENFORCE_NFR").is_some() {
        assert!(cold_time < Duration::from_millis(100) && warm[19] < Duration::from_millis(100));
        assert!(lat[285] < Duration::from_millis(10));
        assert!(
            loaded[95] < Duration::from_millis(10),
            "loaded p95 {:?}",
            loaded[95]
        );
        assert!(used < 1.0);
        assert!(rss < 300_000_000);
    }
}

#[test]
fn sr_22_a_log_or_state_directory_left_open_is_closed_again() {
    let d = dir("sr22");
    write_config(&d, PLAIN);
    std::fs::write(d.join("muster/default.log"), "old\n").unwrap();
    std::fs::set_permissions(
        d.join("muster/default.log"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    std::fs::create_dir_all(d.join("state/muster")).unwrap();
    std::fs::set_permissions(
        d.join("state/muster"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::create_dir_all(d.join("muster/workspaces")).unwrap();
    std::fs::write(d.join("muster/workspaces/one.toml"), "[[tab]]\n").unwrap();
    std::fs::set_permissions(
        d.join("muster/workspaces/one.toml"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let (ok, out) = muster(&d, &["open", "one"]);
    assert!(ok, "{out}");
    let mode = |p: &str| std::fs::metadata(d.join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("muster/default.log"), 0o600);
    let start = Instant::now();
    while !d.join("state/muster/default.layout.toml").exists() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "layout never saved"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        (
            mode("state/muster"),
            mode("state/muster/default.layout.toml")
        ),
        (0o700, 0o600)
    );
    assert!(muster(&d, &["kill-server"]).0);
    std::thread::sleep(Duration::from_millis(300));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn sr_04_a_replaced_client_cannot_resize_the_session() {
    let s = server("sr04c");
    let mut a = attach(&s, hello(100, 30));
    a.wait_for("$");
    for _ in 0..400 {
        a.send(ClientMsg::Resize { cols: 20, rows: 5 });
        a.send(ClientMsg::Resize {
            cols: 100,
            rows: 30,
        });
    }
    a.send(ClientMsg::Resize { cols: 20, rows: 5 });
    let mut b = attach(&s, hello(90, 20));
    b.settle();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(b.value("stty size"), "19 90");
}

#[test]
fn ns_05_search_hidden_history_and_cancel() {
    let s = server("ns05");
    let mut a = attach(&s, hello(100, 18));
    a.keys("seq -f 'cross-pane-%g here' 1 8000\r");
    a.wait_for("cross-pane-8000");
    a.prefix("c");
    a.wait_bar(" 2 ");
    a.prefix("g");
    a.keys("/absent-text\r");
    a.keys("\x1b");
    a.settle();
    assert_eq!(a.value("echo still-here"), "still-here");
    a.prefix("g");
    a.keys("/cross-pane-5042 here\r");
    a.wait_for("matches (1)");
    a.keys("\r");
    a.wait_bar("copy:");
    a.wait_for("cross-pane-5042 here");
}

#[test]
fn ns_10_waiting_first_on_a_short_screen() {
    let s = server("ns10");
    let mut a = attach(&s, hello(48, 8));
    a.keys("printf '\\033]7717;state=working\\007'\r");
    a.wait_bar("●");
    a.prefix("c");
    a.wait_bar(" 2 ");
    a.keys("printf '\\033]7717;state=blocked\\007'\r");
    a.wait_bar("!1");
    a.prefix("1");
    a.prefix("g");
    a.keys("@");
    a.wait_for("Agents (2)");
    a.wait_for("Blocked");
    a.keys("\r");
    a.settle();
    assert!(list(&s).contains("2 shell [blocked] *"));
}

#[test]
fn ns_13_short_help_filters_without_running_actions() {
    let s = server("ns13");
    let mut a = attach(&s, hello(44, 7));
    a.prefix("?");
    a.wait_for("Keys");
    a.keys("/close tab");
    a.wait_for("ctrl+b X");
    a.keys("\x1b");
    a.settle();
    assert_eq!(a.value("echo safe"), "safe");
}

#[test]
fn ns_14_ascii_status() {
    let s = server_with("ns14", "[theme]\npreset='contrast'\nascii_marks=true");
    let mut a = attach(&s, hello(100, 18));
    a.keys("printf '\\033]7717;state=working\\007'\r");
    a.wait_bar("* 1");
    a.keys("printf '\\033]7717;state=done\\007'\r");
    a.wait_bar("+ 1");
}

#[test]
fn ns_15_select_older_row_in_workspace() {
    let s = server("ns15");
    let mut a = attach(&s, hello(100, 18));
    a.keys("printf 'mat''ch-%s\\n' older newer\r");
    a.wait_for("match-newer");
    a.prefix("g");
    a.keys("/match-\x17");
    a.wait_for("matches (2)");
    a.keys("n\r");
    a.wait_bar("copy:");
    a.wait_for("match-older");
}

#[test]
#[ignore]
fn ns_15_twenty_histories() {
    let s = server("ns15load");
    let mut a = attach(&s, hello(120, 40));
    for n in 1..=20 {
        if n > 1 {
            a.prefix("c");
        }
        a.keys(&format!("seq 12000 && echo FILLED-$(({n}+100))\r"));
        a.wait_for(&format!("FILLED-{}", n + 100));
    }
    a.prefix("g");
    a.keys("/absent-text\r");
    let t = Instant::now();
    a.keys("\x03");
    a.keys("echo ready-$((2+2))\r");
    a.wait_for("ready-4");
    eprintln!("cancel to shell output {:?}", t.elapsed());
    a.prefix("g");
    let t = Instant::now();
    a.keys("/absent-text\r");
    a.wait_for("matches (0)");
    eprintln!("20 full histories {:?}", t.elapsed());
}

#[test]
fn ns_16_template_preview_and_launch() {
    let s = server("ns16");
    let mut a = attach(&s, hello(100, 30));
    assert!(!muster(&s.dir, &["template", "new", "../bad"]).0);
    assert!(muster(&s.dir, &["template", "new", "demo"]).0);
    assert!(!muster(&s.dir, &["template", "new", "demo"]).0);
    let (ok, text) = muster(&s.dir, &["template", "show", "demo"]);
    assert!(
        ok && text.contains("project (2 panes)") && text.contains("tests"),
        "{text}"
    );
    assert!(!list(&s).contains("demo"));
    assert!(muster(&s.dir, &["open", "demo"]).0);
    a.wait_bar("project");
    a.wait_for("│");
    assert!(list(&s).contains("demo (current)"));
}

#[test]
fn ns_17_18_git_views_leave_the_shell_usable() {
    let s = server("ns17");
    let mut a = attach(&s, hello(100, 24));
    let bin = env!("CARGO_BIN_EXE_muster");
    a.keys(&format!("cd '{}' && git init -q && echo hello > sample && git add sample && echo world >> sample && '{bin}' worktree pick\r",s.dir.display()));
    a.wait_for("Worktrees  1/1");
    a.keys("\r");
    a.settle();
    assert_eq!(a.value("pwd"), s.dir.display().to_string());
    a.keys("exit\r");
    a.settle();
    a.keys(&format!("'{bin}' worktree pick\r"));
    a.wait_for("Worktrees  1/1");
    a.keys("q");
    a.settle();
    a.keys(&format!("'{bin}' review --view\r"));
    a.wait_for("+world");
    a.keys("nq");
    a.settle();
    assert_eq!(a.value("cat sample | tail -1"), "world");
    a.keys(&format!("'{bin}' review --staged --view\r"));
    a.wait_for("+hello");
    a.keys("q");
    a.settle();
    assert_eq!(a.value("git diff --cached --name-only"), "sample");
}

#[test]
fn ns_19_20_float_inspect_and_restore() {
    let s = server("ns19");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("v");
    a.wait_for("│");
    let pid = a.value("echo $$");
    a.prefix("f");
    a.wait_for("Floating pane");
    assert_eq!(a.value("stty size"), "23 80");
    a.prefix("i");
    a.wait_bar(&format!("PID {pid}"));
    a.wait_bar("RSS");
    a.prefix("f");
    a.settle();
    assert_eq!(a.value("stty size"), "29 50");
    assert_eq!(a.value("echo $$"), pid);
}

#[test]
fn ns_21_completion_in_a_hidden_pane() {
    let s = server_with("ns21", "completion_alerts=true");
    let mut a = attach(&s, hello(100, 30));
    assert!(!muster(&s.dir, &["done"]).0);
    a.keys(&format!(
        "sleep 1; '{}' done\r",
        env!("CARGO_BIN_EXE_muster")
    ));
    a.prefix("c");
    a.wait_bar("completion reported by pane");
    assert_eq!(a.bells, 1);
    assert!(!list(&s).contains("[done]"));
}

#[test]
fn ns_22_production_filter_and_reuse() {
    let s = ssh_server("ns22", "");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("s");
    a.wait_for("ssh to:");
    a.keys("!DB\r");
    a.wait_for("FAKE-SSH 2 args: -- db-prod");
    a.prefix("1");
    a.wait_bar(" 1 ");
    a.prefix("s");
    a.wait_for("db-prod  PROD  OPEN");
    a.keys("!\x0f");
    a.wait_for("FAKE-SSH 2 args: -- db-prod");
    assert_eq!(
        std::fs::read_to_string(s.dir.join("ssh-args")).unwrap(),
        "-- db-prod\n"
    );
}

#[test]
fn ns_23_back_forward_and_closed_panes() {
    let s = server("ns23");
    let mut a = attach(&s, hello(100, 30));
    let first = a.value("echo $$");
    a.prefix("v");
    a.wait_for("│");
    let second = a.value("echo $$");
    a.prefix("c");
    a.settle();
    let third = a.value("echo $$");
    a.prefix("{");
    a.settle();
    assert_eq!(a.value("echo $$"), second);
    a.prefix("{");
    a.settle();
    assert_eq!(a.value("echo $$"), first);
    a.prefix("}");
    a.settle();
    assert_eq!(a.value("echo $$"), second);
    a.prefix("}");
    a.settle();
    assert_eq!(a.value("echo $$"), third);
    a.keys("exit\r");
    a.wait_for("│");
    a.prefix("{");
    a.settle();
    assert_eq!(a.value("echo $$"), first);
}

#[test]
fn theme_picker_cancels_then_saves_only_the_preset() {
    let original = "mouse = false\n[theme]\npreset = 'light' # keep\naccent = 11\n";
    let s = server_with("themes", original);
    let path = s.dir.join("muster/config.toml");
    let mut a = attach(&s, hello(100, 24));
    a.prefix("t");
    a.wait_for("Light *");
    a.keys("\x1b[B\x1b");
    a.settle();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    a.prefix("t");
    a.wait_for("Light *");
    a.keys("\x1b[B\r");
    a.wait_bar("theme saved: contrast");
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        original.replace("'light'", "\"contrast\"")
    );
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.prefix("t");
    a.wait_for("High Contrast *");
}

#[test]
fn theme_picker_creates_missing_config_and_rejects_bad_edits() {
    let s = server("theme-create");
    let path = s.dir.join("muster/config.toml");
    std::fs::remove_file(&path).unwrap();
    let mut a = attach(&s, hello(100, 24));
    a.prefix("t");
    a.wait_for("Dark (Mint) *");
    a.keys("k\r");
    a.wait_bar("theme saved: terminal");
    assert!(std::fs::read_to_string(&path).unwrap().contains("terminal"));
    write_config(&s.dir, "[broken");
    a.prefix("t");
    a.wait_for("Terminal *");
    a.keys("j\r");
    a.wait_bar("theme not saved");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "[broken");
}

#[test]
fn fleet_visibility_follows_each_attachment() {
    let s = ssh_server("fleet-view", "");
    std::fs::write(
        s.dir.join("muster/inventory.yaml"),
        include_str!("../../../examples/inventory.example.yaml"),
    )
    .unwrap();
    let mut a = attach(
        &s,
        Hello {
            show_fleet: true,
            ..hello(130, 30)
        },
    );
    a.prefix("R");
    a.wait_for("demo-lab");
    assert!(a.text().contains("CLUSTERS  Ctrl+B a"));
    drop(a);
    let mut b = attach(&s, hello(130, 30));
    b.wait_for("WORKSPACES");
    assert!(!b.text().contains("demo-lab"));
    b.prefix("s");
    b.wait_for("demo-lab");
    assert!(!s.dir.join("ssh-args").exists());
}

#[test]
fn inventory_jump_picker_reload_and_grid() {
    let s = ssh_server("fleet", "");
    let mut a = attach(
        &s,
        Hello {
            show_fleet: true,
            ..hello(130, 30)
        },
    );
    let path = s.dir.join("muster/inventory.yaml");
    std::fs::write(
        &path,
        include_str!("../../../examples/inventory.example.yaml"),
    )
    .unwrap();
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.wait_for("demo-lab");
    let row = a
        .screen
        .iter()
        .position(|line| line.contains("demo-lab"))
        .unwrap()
        + 1;
    a.keys(&format!("\x1b[<2;4;{row}M\x1b[<2;4;{row}m"));
    a.wait_for("Review host keys");
    a.keys("\r");
    a.settle();
    assert!(!a.text().contains("Review host keys"));
    assert!(!s.dir.join("ssh-args").exists());
    a.prefix("s");
    a.keys("west vip\x04");
    a.wait_for("Jump: gateway.example.invalid");
    a.keys("\x04\r");
    a.wait_for("FAKE-SSH 4 args: -J gateway.example.invalid -- operator@192.0.2.13");
    a.wait_for("master-2 · rack-a04");
    a.prefix("u");
    a.wait_for("3 demo-lab/master-2");
    a.wait_for("FAKE-SSH 4 args: -J gateway.example.invalid -- operator@192.0.2.13");
    let (ok, out) = muster(
        &s.dir,
        &[
            "fleet",
            "open",
            "demo-lab",
            "--role",
            "control-plane",
            "--layout",
            "grid",
        ],
    );
    assert!(ok, "{out}");
    a.wait_for("master-0 rack-a02");
    a.wait_for("master-1 rack-a03");
    std::fs::write(&path, "bad").unwrap();
    a.prefix("R");
    a.wait_bar("inventory.yaml");
    a.prefix("s");
    a.keys("rack-a05");
    a.wait_for("demo-lab/worker-0");
}

#[test]
fn fleet_ssh_alert_is_opt_in() {
    let s = ssh_server("ssh-alert", "ssh_alerts=true\n");
    let mut a = attach(&s, hello(100, 30));
    a.prefix("s");
    a.keys("web1\r");
    a.wait_for("FAKE-SSH");
    a.keys("sleep 1; exit\r");
    a.prefix("1");
    a.wait_bar("background SSH session ended");
    assert_eq!(a.bells, 1);
}

#[test]
fn monitor_rejects_escape_sequences() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_muster"))
        .env_clear()
        .env("HOME", std::env::temp_dir().join("no-muster-config"))
        .args(["monitor", "lab", "nodes"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"box Ready\x1b]52;c;Zm9v\x07\n")
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty() && !result.stderr.contains(&27));
}

#[test]
fn inventory_multi_select_stacked_and_stale_config() {
    let s = ssh_server("fleet-stack", "");
    let mut a = attach(&s, hello(120, 30));
    let path = s.dir.join("muster/inventory.yaml");
    let sample = include_str!("../../../examples/inventory.example.yaml");
    std::fs::write(&path, sample).unwrap();
    let (ok, out) = muster(&s.dir, &["ssh", "demo-lab/master-0"]);
    assert!(!ok && out.contains("reload"), "{out}");
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.prefix("s");
    a.keys("master\t\x1b[B\t");
    a.wait_for("2 selected");
    a.keys("\x14");
    a.wait_for("master-0 rack-a02");
    a.wait_for("master-1 rack-a03");
    std::fs::write(path, sample.replace("rack-a02", "other-machine")).unwrap();
    a.prefix("R");
    a.wait_bar("close affected SSH panes");
}

fn demo_client(d: &std::path::Path) {
    let bin = d.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("oc");
    std::fs::write(
        &path,
        r#"#!/bin/sh
echo "$*" >> "$HOME/queries"
case "$*" in
 *get-contexts*) echo demo ;;
 *port-forward*) echo "$$" > "$HOME/forward-pid"; echo test-forward-started; exec /bin/sleep 120 ;;
 *--follow*) printf 'log line\033]52;c;evil\007\n' ;;
 *"get namespaces"*) printf 'NAME STATUS\napps Active\n' ;;
 *"get pods"*) printf 'NAME READY STATUS\napi-0 1/1 Running\n' ;;
 *"describe pod"*) printf 'Inspecting api-0\033]52;c;evil\007\n' ;;
 *"get events"*) head -c 1048577 /dev/zero ;;
 *"get deployments"*) echo private-error >&2; exit 1 ;;
 *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn kube_explicit_reads_only() {
    let d = dir("cluster-reads");
    demo_client(&d);
    write_config(&d, PLAIN);
    let s = Server {
        child: spawn(&d),
        dir: d,
    };
    let start = Instant::now();
    while !socket_path(&s.dir).exists() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut a = attach(&s, hello(110, 24));
    a.wait_for("$");
    let file = s.dir.join("queries");
    assert!(muster(&s.dir, &["kube", "plan", "oc", "demo", "apps", "pods"]).0);
    assert!(!muster(&s.dir, &["kube", "run", "oc", "demo", "apps", "delete"]).0);
    assert!(!file.exists());
    a.keys(&format!(
        "'{}' kube pick oc\r",
        env!("CARGO_BIN_EXE_muster")
    ));
    a.wait_for("local · context");
    a.keys("\r");
    a.wait_for("local · demo · namespace");
    a.keys("\r");
    a.wait_for("metrics pods");
    a.keys("jk");
    a.settle();
    let calls = || std::fs::read_to_string(&file).unwrap().lines().count();
    assert_eq!(calls(), 2);
    a.keys("\r");
    a.wait_for("api-0 1/1 Running");
    a.keys("\r");
    a.wait_for("previous");
    a.keys("\r");
    a.wait_for("Inspecting api-0");
    assert_eq!(calls(), 4);
    a.keys("q");
    a.wait_for("previous");
    a.keys("q");
    a.wait_for("api-0 1/1 Running");
    a.keys("q");
    a.wait_for("metrics pods");
    a.keys("q");
    a.settle();
    assert_eq!(calls(), 4);
    let (ok, text) = muster(&s.dir, &["kube", "run", "oc", "demo", "apps", "events"]);
    assert!(!ok && text.contains("exceeds"), "{text}");
    let (ok, text) = muster(
        &s.dir,
        &["kube", "run", "oc", "demo", "apps", "deployments"],
    );
    assert!(!ok && !text.contains("private-error"));
    let (ok, text) = muster(&s.dir, &["kube", "run", "oc", "demo", "apps", "diagnose"]);
    assert!(
        !ok && text.contains("Incomplete diagnostic report")
            && text.contains("-- operators --")
            && !text.contains("private-error")
    );
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("--field-selector=type=Warning")
    );
}

#[test]
fn kube_forward_is_local_foreground_and_interruptible() {
    let s = server("cluster-forward");
    demo_client(&s.dir);
    let mut a = attach(&s, hello(120, 30));
    a.wait_for("$");
    let args = ["oc", "demo", "apps", "forward", "web", "18080:80"];
    for mode in ["plan", "run"] {
        let (ok, _) = muster(&s.dir, &[&["kube", mode][..], &args].concat());
        assert_eq!(ok, mode == "plan");
    }
    assert!(
        !muster(
            &s.dir,
            &[&["kube", "run", "--via", "demo/host"][..], &args].concat()
        )
        .0
    );
    assert!(!s.dir.join("queries").exists());
    let exe = env!("CARGO_BIN_EXE_muster");
    a.keys(&format!("'{exe}' kube run {}\r", args.join(" ")));
    a.wait_for("test-forward-started");
    assert_eq!(
        wait_file(&s.dir.join("queries")).trim(),
        "--context=demo --namespace=apps port-forward --address=127.0.0.1 web 18080:80"
    );
    let pid = wait_file(&s.dir.join("forward-pid"));
    let process = PathBuf::from(format!("/proc/{}", pid.trim()));
    assert!(process.exists());
    a.keys("\x03");
    a.settle();
    assert_eq!(a.value("echo stopped"), "stopped");
    assert!(!process.exists());
    let (ok, out) = muster(
        &s.dir,
        &["kube", "run", "oc", "demo", "apps", "follow", "web"],
    );
    assert!(ok && out.contains("log line") && !out.contains(['\x1b', '\x07']));
}

#[test]
fn runbook_requires_exact_interactive_approval() {
    let s = server("runbooks");
    let path = s.dir.join("muster/runbooks.yaml");
    std::fs::write(&path, "lab/check: /usr/bin/cp /etc/os-release marker\n").unwrap();
    assert_eq!(
        muster(&s.dir, &["runbook", "list", "CHECK"]).1.trim(),
        "lab/check"
    );
    assert!(!muster(&s.dir, &["runbook", "run", "lab/check"]).0);
    let mut a = attach(&s, hello(110, 24));
    a.wait_for("$");
    let command = format!("'{}' runbook run lab/check\r", env!("CARGO_BIN_EXE_muster"));
    a.keys(&command);
    a.wait_for("Type lab/check to execute");
    a.keys("no\r");
    a.wait_for("cancelled");
    assert!(!s.dir.join("marker").exists());
    a.keys(&command);
    a.settle();
    a.keys("lab/check\r");
    wait_file(&s.dir.join("marker"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(!muster(&s.dir, &["runbook", "show", "lab/check"]).0);
}

/// A runtime whose server is started by the command under test.
struct Cold(PathBuf);

impl Cold {
    fn new(name: &str) -> Cold {
        let s = ssh_server(name, "");
        assert!(muster(&s.dir, &["kill-server"]).0);
        let d = s.dir.clone();
        let mut s = std::mem::ManuallyDrop::new(s);
        s.child.wait().unwrap();
        let c = Cold(d);
        c.write(
            "muster/inventory.yaml",
            include_str!("../../../examples/inventory.example.yaml"),
        );
        for name in ["one", "two"] {
            c.write(
                &format!("muster/workspaces/{name}.toml"),
                &format!("name = \"{name}\"\n[[tab]]\n"),
            );
        }
        c
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn layout(&self) -> PathBuf {
        self.0.join("state/muster/default.layout.toml")
    }

    fn list(&self) -> String {
        muster(&self.0, &["ls"]).1
    }

    /// Ends the server the way a power cut would.
    fn crash(&self) {
        let Ok(s) = UnixStream::connect(socket_path(&self.0)) else {
            return;
        };
        let pid = rustix::net::sockopt::socket_peercred(&s).unwrap().pid;
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        while UnixStream::connect(socket_path(&self.0)).is_ok() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn kept(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.0.join("state/muster"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_str().unwrap().contains(".saved-"))
            .collect()
    }
}

impl Drop for Cold {
    fn drop(&mut self) {
        self.crash();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SAVED: &str = "[[workspace]]\nname = \"kept\"\n[[workspace.tab]]\nname = \"notes\"\n[[workspace.tab]]\nhost = \"web1\"\n[[workspace]]\nname = \"other\"\n[[workspace.tab]]\n";

#[test]
fn ns_26_a_first_request_restores_before_it_opens() {
    std::thread::scope(|scope| {
        for (i, args) in [
            &["open", "one"][..],
            &["ssh", "demo-lab/master-0"],
            &["fleet", "open", "demo-lab"],
        ]
        .into_iter()
        .enumerate()
        {
            scope.spawn(move || {
                let c = Cold::new(&format!("ns26-{i}"));
                c.write("state/muster/default.layout.toml", SAVED);
                let (ok, out) = muster(&c.0, args);
                assert!(ok, "{out}");
                // Long enough for two autosaves.
                std::thread::sleep(Duration::from_millis(4500));
                let before = c.list();
                assert!(
                    before.starts_with("kept\n  1 notes *\n  2 web1 [disconnected]\nother\n")
                        && before.matches("(current)").count() == 1
                        && before.matches("\n  ").count() >= 4,
                    "{before}"
                );
                let calls = std::fs::read_to_string(c.0.join("ssh-args")).unwrap_or_default();
                assert!(!calls.contains("web1"), "{calls}");
                c.crash();
                let (ok, out) = muster(&c.0, &["open", "two"]);
                assert!(ok, "{out}");
                let after = c.list();
                assert_eq!(after.matches("kept").count(), 1, "{after}");
                assert_eq!(after.matches("two").count(), 1, "{after}");
                assert!(after.contains("notes") && after.contains("other"));
            });
        }
    });
}

#[test]
fn ns_26_simultaneous_and_failed_first_requests_restore_once() {
    let c = Cold::new("ns26-race");
    c.write("state/muster/default.layout.toml", SAVED);
    assert!(!muster(&c.0, &["open", "missing"]).0);
    assert_eq!(c.list().matches("kept").count(), 1);
    c.crash();
    std::thread::scope(|s| {
        for name in ["one", "two"] {
            let c = &c;
            s.spawn(move || {
                let (ok, out) = muster(&c.0, &["open", name]);
                assert!(ok, "{out}");
            });
        }
    });
    let text = c.list();
    for name in ["kept", "other", "one", "two"] {
        assert_eq!(text.matches(name).count(), 1, "{text}");
    }
}

#[test]
fn ns_27_a_layout_that_cannot_be_restored_is_kept() {
    let many = |n: usize| "[[workspace]]\nname = \"w\"\n[[workspace.tab]]\n".repeat(n);
    std::thread::scope(|scope| {
        for (i, (text, mode)) in [
            ("not toml".to_string(), 0o600),
            (many(33), 0o600),
            (SAVED.to_string(), 0o666),
            ("x".repeat((1 << 20) + 1), 0o600),
        ]
        .into_iter()
        .enumerate()
        {
            scope.spawn(move || {
                let c = Cold::new(&format!("ns27-{i}"));
                c.write("state/muster/default.layout.toml", &text);
                std::fs::set_permissions(c.layout(), std::fs::Permissions::from_mode(mode))
                    .unwrap();
                assert!(muster(&c.0, &["open", "one"]).0);
                std::thread::sleep(Duration::from_millis(2500));
                let kept = c.kept();
                assert_eq!(kept.len(), 1);
                assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), text);
                assert!(std::fs::read_to_string(c.layout()).unwrap().contains("one"));
                assert!(muster(&c.0, &["kill-server"]).0);
                std::thread::sleep(Duration::from_millis(500));
                assert!(!c.layout().exists() && kept[0].exists());
            });
        }
    });
}

#[test]
fn ns_27_an_unused_server_leaves_the_layout_alone() {
    let c = Cold::new("ns27-unused");
    c.write("state/muster/default.layout.toml", SAVED);
    let mut child = spawn(&c.0);
    while UnixStream::connect(socket_path(&c.0)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(muster(&c.0, &["kill-server"]).0);
    child.wait().unwrap();
    assert_eq!(std::fs::read_to_string(c.layout()).unwrap(), SAVED);
}

#[test]
fn ns_27_workspaces_stop_at_the_limit_that_can_be_saved() {
    let c = Cold::new("ns27-limit");
    c.write(
        "state/muster/default.layout.toml",
        &"[[workspace]]\nname = \"w\"\n[[workspace.tab]]\n".repeat(32),
    );
    let (ok, out) = muster(&c.0, &["open", "one"]);
    assert!(!ok && out.contains("at most 32 workspaces"), "{out}");
    std::thread::sleep(Duration::from_millis(2500));
    let (ok, text) = muster(&c.0, &["restore"]);
    assert!(ok && text.matches('w').count() >= 32, "{text}");
    assert!(c.kept().is_empty());
}

#[cfg(debug_assertions)]
#[test]
fn ns_28_a_dead_mount_stalls_only_its_own_pane() {
    let d = dir("ns28");
    write_config(&d, PLAIN);
    let mount = d.join("mount");
    std::fs::create_dir_all(&mount).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_muster"))
        .arg("__server")
        .env("XDG_RUNTIME_DIR", &d)
        .env("HOME", &d)
        .env("XDG_CONFIG_HOME", &d)
        .env("XDG_STATE_HOME", d.join("state"))
        .env("MUSTER_TEST_STALL", &mount)
        .env("SHELL", "/bin/bash")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    while UnixStream::connect(socket_path(&d)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let s = Server { dir: d, child };
    let mut a = attach(&s, hello(140, 40));
    a.wait_for("$");
    a.keys(&format!("cd '{}'\r", mount.display()));
    assert_eq!(a.value("pwd"), mount.display().to_string());
    let start = Instant::now();
    a.prefix("v");
    a.prefix("h");
    for _ in 0..20 {
        a.prefix("c");
        a.prefix("1");
    }
    assert_eq!(a.value("echo $((40+2))"), "42");
    a.send(ClientMsg::Resize {
        cols: 120,
        rows: 30,
    });
    assert_eq!(a.value("stty size").split(' ').next(), Some("29"));
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    // The autosave still records where the stalled panes were meant to be.
    let layout = s.dir.join("state/muster/default.layout.toml");
    let wanted = format!("dir = \"{}\"", mount.display());
    let start = Instant::now();
    while std::fs::read_to_string(&layout).map_or(0, |t| t.matches(&wanted).count()) != 22 {
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(50));
    }
    a.prefix("q");
    assert_eq!(a.wait_end(), ServerMsg::Detached("detached".into()));
    std::fs::write(s.dir.join("mount-is-back"), "").unwrap();
    let mut b = attach(&s, hello(140, 40));
    b.settle();
    b.prefix("2");
    b.settle();
    b.asked = 10;
    assert_eq!(b.value("pwd"), mount.display().to_string());
    assert_eq!(b.value("echo [$MUSTER_PANE_DIR]"), "[]");
}

#[test]
fn ns_28_a_missing_directory_falls_back_to_home() {
    let c = Cold::new("ns28-gone");
    c.write(
        "state/muster/default.layout.toml",
        "[[workspace]]\n[[workspace.tab]]\ndir = \"/nonexistent/place\"\n",
    );
    let child = spawn(&c.0);
    while UnixStream::connect(socket_path(&c.0)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let s = std::mem::ManuallyDrop::new(Server {
        dir: c.0.clone(),
        child,
    });
    let mut a = attach(&s, hello(100, 30));
    assert_eq!(a.value("pwd"), c.0.display().to_string());
}

#[test]
fn ns_29_a_pane_process_that_hides_or_exits_early_is_refused() {
    let s = server("ns29");
    let mut a = attach(&s, hello(100, 30));
    let script = s.dir.join("poke.py");
    std::fs::write(
        &script,
        r#"import os, socket, struct, sys
hits = 0
with open("/proc/self/comm", "wb") as f:
    f.write(b"\xff) S 1")
for i in range(300):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(2)
    pid = os.fork() if i % 2 else 0
    if pid == 0:
        s.connect(sys.argv[1])
        if i % 2:
            os._exit(0)
    else:
        os.waitpid(pid, 0)
    try:
        s.sendall(struct.pack("<I", 1) + b"\x07")
        hits += len(s.recv(64)) > 0
    except OSError:
        pass
    s.close()
print("hits=%d." % hits)
"#,
    )
    .unwrap();
    a.keys(&format!(
        "python3 -I '{}' '{}'\r",
        script.display(),
        socket_path(&s.dir).display()
    ));
    a.wait_for("hits=0.");
}

#[test]
fn ns_30_a_refused_gateway_is_never_bypassed() {
    let d = dir("ns30");
    write_config(&d, PLAIN);
    let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    std::fs::write(
        d.join("muster/inventory.yaml"),
        format!(
            "version: 1\nclusters:\n  lab:\n    hosts:\n      app:\n        machine: a\n        role: worker\n        address: 127.0.0.1\n        port: {}\n        jump_host: 127.0.0.1:1\n",
            target.local_addr().unwrap().port()
        ),
    )
    .unwrap();
    for args in [
        &["fleet", "health", "lab"][..],
        &[
            "kube", "run", "--via", "lab/app", "oc", "demo", "apps", "pods",
        ],
    ] {
        let (ok, out) = muster(&d, args);
        assert!(
            !ok && out.contains("Unreachable (gateway 127.0.0.1:1 or host)"),
            "{out}"
        );
    }
    assert!(
        target.accept().is_err(),
        "the target was contacted directly"
    );
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn ns_31_an_edited_inventory_starts_nothing_until_it_is_reloaded() {
    let c = Cold::new("ns31");
    let sample = include_str!("../../../examples/inventory.example.yaml");
    let child = spawn(&c.0);
    while UnixStream::connect(socket_path(&c.0)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let s = std::mem::ManuallyDrop::new(Server {
        dir: c.0.clone(),
        child,
    });
    let mut a = attach(
        &s,
        Hello {
            show_fleet: true,
            ..hello(140, 40)
        },
    );
    a.wait_for("demo-lab");
    let row = |a: &Client, name: &str| a.screen.iter().position(|l| l.contains(name)).unwrap() + 1;
    let edits = [
        sample.replace("gateway.example.invalid", "other.example.invalid"),
        sample.replace("user: admin", "user: root"),
        sample.replace("environment: ", "environment: x"),
        sample.replace("master-2:", "master-9:"),
        "broken".to_string(),
    ];
    for (i, text) in edits.iter().enumerate() {
        assert_ne!(text, sample);
        c.write("muster/inventory.yaml", text);
        if i % 2 == 0 {
            // A rejected reload keeps the old list on screen and must change nothing.
            if text == "broken" {
                a.prefix("R");
                a.wait_bar("inventory.yaml");
            }
        }
        let y = row(&a, "demo-lab");
        a.keys(&format!("\x1b[<2;4;{y}M\x1b[<2;4;{y}m"));
        a.wait_for("the inventory changed since it was loaded");
        assert!(!a.text().contains("Review host keys"));
        a.keys("\r");
        a.settle();
    }
    c.write(
        "muster/inventory.yaml",
        &sample.replace("gateway.example.invalid", "other.example.invalid"),
    );
    a.prefix("s");
    a.wait_for("ssh to:");
    a.keys("rack-a02\r");
    a.wait_for("the inventory changed since it was loaded");
    assert!(!c.0.join("ssh-args").exists());
    a.prefix("X");
    a.settle();
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.prefix("s");
    a.wait_for("ssh to:");
    a.keys("rack-a02\r");
    a.wait_for("FAKE-SSH");
    assert!(
        std::fs::read_to_string(c.0.join("ssh-args"))
            .unwrap()
            .contains("-J other.example.invalid")
    );
}

#[test]
fn ns_38_the_diagnose_preview_matches_what_runs() {
    let d = dir("ns38");
    demo_client(&d);
    std::fs::copy(d.join(".local/bin/oc"), d.join(".local/bin/kubectl")).unwrap();
    for (client, count) in [("oc", 6), ("kubectl", 5)] {
        let log = d.join("queries");
        let _ = std::fs::remove_file(&log);
        let (ok, plan) = muster(&d, &["kube", "plan", client, "demo", "apps", "diagnose"]);
        assert!(ok && !log.exists(), "{plan}");
        muster(&d, &["kube", "run", client, "demo", "apps", "diagnose"]);
        let ran = std::fs::read_to_string(&log).unwrap();
        let ran: Vec<_> = ran.lines().map(|l| format!("{client} {l}")).collect();
        assert_eq!(plan.lines().collect::<Vec<_>>(), ran);
        assert_eq!(ran.len(), count);
        // The stand-in answers some queries only, which must not look like a full report.
        assert!(
            ran.iter()
                .all(|l| l.contains("--context=demo --namespace=apps"))
        );
    }
    assert!(!muster(&d, &["kube", "plan", "oc", "a;b", "apps", "diagnose"]).0);
    std::fs::remove_dir_all(d).unwrap();
}

/// Runs the program in a pane of an outer server, against a runtime of its own.
struct Nested {
    outer: Server,
    client: Client,
    inner: PathBuf,
}

impl Nested {
    fn new(name: &str) -> Nested {
        let outer = server(name);
        let inner = outer.dir.join("in");
        for path in ["", "muster", "state", "state/muster"] {
            std::fs::create_dir_all(inner.join(path)).unwrap();
            std::fs::set_permissions(inner.join(path), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let mut client = attach(&outer, hello(110, 30));
        client.wait_for("$");
        client.keys(&format!(
            "m() {{ env -u MUSTER XDG_RUNTIME_DIR='{0}' XDG_CONFIG_HOME='{0}' XDG_STATE_HOME='{0}/state' '{1}' \"$@\"; }}\r",
            inner.display(),
            env!("CARGO_BIN_EXE_muster")
        ));
        client.keys("clear\r");
        client.settle();
        Nested {
            outer,
            client,
            inner,
        }
    }

    fn cli(&self, args: &[&str]) -> (bool, String) {
        muster(&self.inner, args)
    }

    fn save(&self, session: &str, text: &str) {
        let path = self
            .inner
            .join(format!("state/muster/{session}.layout.toml"));
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn detach(&mut self) {
        self.client.keys("\x02\x02q");
        self.client.wait_for("[detached]");
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        for name in ["live", "saved", "made", "clean", "default"] {
            muster(&self.inner, &["-s", name, "kill-server"]);
        }
        let _ = self.outer.child.kill();
    }
}

#[test]
fn ns_34_sessions_lists_without_starting_or_changing_anything() {
    let n = Nested::new("ns34-list");
    let state = n.inner.join("state/muster");
    assert_eq!(n.cli(&["sessions", "list"]).1.trim(), "no sessions");
    std::fs::create_dir_all(n.inner.join("muster/workspaces")).unwrap();
    std::fs::write(
        n.inner.join("muster/workspaces/one.toml"),
        "[[tab]]\n[[tab]]\n",
    )
    .unwrap();
    std::fs::set_permissions(
        n.inner.join("muster/workspaces/one.toml"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(n.cli(&["-s", "live", "open", "one"]).0);
    n.save("live", SAVED);
    n.save("saved", SAVED);
    n.save("damaged", "nope");
    let runtime = n.inner.join("muster");
    drop(std::os::unix::net::UnixListener::bind(runtime.join("stale.sock")).unwrap());
    let hung = std::os::unix::net::UnixListener::bind(runtime.join("hung.sock")).unwrap();
    let files = || {
        let mut all: Vec<_> = [&state, &runtime]
            .into_iter()
            .flat_map(|d| std::fs::read_dir(d).unwrap())
            .map(|e| e.unwrap().path())
            .collect();
        all.sort();
        all
    };
    let before = files();
    let start = Instant::now();
    let (ok, out) = n.cli(&["sessions", "list"]);
    assert!(ok && start.elapsed() < Duration::from_secs(3), "{out}");
    let rows: Vec<Vec<&str>> = out
        .lines()
        .map(|l| l.split_whitespace().collect())
        .collect();
    let shown: Vec<String> = rows.iter().map(|r| r[..4.min(r.len())].join(" ")).collect();
    assert_eq!(
        shown,
        [
            "damaged Stopped · saved",
            "hung Running · does",
            "live Running · 1",
            "saved Stopped · saved"
        ],
        "{out}"
    );
    assert!(out.contains("1 workspaces, 2 tabs") && out.contains("cannot be read"));
    assert_eq!(files(), before);
    drop(hung);
    assert!(!n.cli(&["sessions"]).0);
    assert!(!n.cli(&["sessions", "rename", "live", "x"]).0);
    for taken in ["live", "saved", "damaged", "../x", "Bad"] {
        assert!(!n.cli(&["sessions", "new", taken]).0, "{taken}");
    }
    assert_eq!(
        std::fs::read_to_string(state.join("saved.layout.toml")).unwrap(),
        SAVED
    );
}

#[test]
fn ns_34_the_picker_previews_starts_and_returns() {
    let mut n = Nested::new("ns34-pick");
    n.save("saved", SAVED);
    let layout = n.inner.join("state/muster/saved.layout.toml");
    n.client.keys("m sessions\r");
    n.client.wait_for("Stopped · saved layout");
    n.client.keys("/sav\r\r");
    n.client.wait_for("Start saved with this layout?");
    n.client.wait_for("SSH web1 (manual)");
    n.client.keys("\r");
    n.client.wait_for("not started");
    assert_eq!(std::fs::read_to_string(&layout).unwrap(), SAVED);
    assert!(!n.inner.join("muster/saved.sock").exists());
    n.client.keys("\r");
    n.client.wait_for("Sessions  1/3");
    n.client.keys("\r");
    n.client.wait_for("Start saved with this layout?");
    n.client.keys("y\r");
    n.client.wait_for("WORKSPACES");
    n.client.wait_for("› kept");
    n.detach();
    n.client.keys("clear; m sessions\r");
    n.client.wait_for("Running · 2 workspaces, 3 tabs");
    n.client.keys("\r");
    n.client.wait_for("WORKSPACES");
    n.detach();
    n.client.keys("clear; m sessions\r");
    n.client.wait_for("+ New session");
    n.client.keys("jx/new\r\r");
    n.client.wait_for("Name for the new session");
    n.client.keys("saved\r");
    n.client.wait_for("already in use");
    n.client.keys("\r");
    n.client.wait_for("Sessions  1/3");
    n.client.keys("j\r");
    n.client.wait_for("Name for the new session");
    n.client.keys("made\r");
    n.client.wait_for("WORKSPACES");
    n.client.settle();
    n.detach();
    assert!(n.cli(&["-s", "made", "ls"]).0);
}

#[test]
fn ns_34_fresh_settings_stay_inside_their_session() {
    let mut n = Nested::new("ns34-fresh");
    let personal = "[theme]\npreset = \"light\"\n";
    write_config(&n.inner, personal);
    std::fs::write(
        n.inner.join("muster/inventory.yaml"),
        include_str!("../../../examples/inventory.example.yaml"),
    )
    .unwrap();
    n.client.keys("m sessions new clean --fresh\r");
    n.client.wait_for("WORKSPACES");
    n.client.settle();
    n.client.settle();
    assert!(!n.client.text().contains("demo-lab"));
    n.client
        .keys("echo \"[$XDG_CONFIG_HOME][$XDG_STATE_HOME]\"\r");
    let paths = format!("[{0}][{0}/state]", n.inner.display());
    n.client.wait_for(&paths);
    n.client.keys("\x02\x02t");
    n.client.wait_for("Dark (Mint) *");
    n.client.keys("k\r");
    n.client.wait_for("theme saved: terminal");
    let config = n.inner.join("muster/config.toml");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), personal);
    let state = n.inner.join("state/muster");
    let own = state.join("clean.settings/config.toml");
    assert!(std::fs::read_to_string(&own).unwrap().contains("terminal"));
    let start = Instant::now();
    while !state.join("clean.layout.toml").exists() {
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(50));
    }
    // After a crash the session comes back with the settings it had.
    let sock = muster_proto::session_socket(&n.inner, "clean");
    let s = UnixStream::connect(&sock).unwrap();
    let pid = rustix::net::sockopt::socket_peercred(&s).unwrap().pid;
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    n.client.wait_for("lost the connection");
    assert!(n.cli(&["sessions", "list"]).1.contains("own settings"));
    n.client.keys("clear; m -s clean\r");
    n.client.wait_for("WORKSPACES");
    n.client.settle();
    n.client.keys("\x02\x02t");
    n.client.wait_for("Terminal *");
    n.client.keys("\x1b");
    n.detach();
    assert!(n.cli(&["-s", "clean", "kill-server"]).0);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!std::fs::read_dir(&state).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_str()
            .unwrap()
            .starts_with("clean")
    }),);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), personal);
}

#[test]
fn ns_34_two_people_choosing_one_name_do_not_share_it() {
    let mut n = Nested::new("ns34-race");
    n.client
        .keys("for i in 1 2 3; do m sessions new made </dev/null; done; echo end$((1+1))\r");
    n.client.wait_for("end2");
    assert!(n.client.text().contains("needs a terminal"));
    assert!(!n.inner.join("muster/made.sock").exists());
    // Hold the name the way a server that is just starting does.
    let lock = std::fs::File::create(n.inner.join("muster/made.lock")).unwrap();
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let other = std::os::unix::net::UnixListener::bind(n.inner.join("muster/late.sock")).unwrap();
    n.client.keys("clear; m sessions new made\r");
    n.client.wait_for("already running");
    drop((lock, other));
}

#[test]
fn ns_35_an_incident_opens_only_what_was_confirmed() {
    let mut n = Nested::new("ns35");
    let home = n.outer.dir.clone();
    let put = |path: PathBuf, text: &str, mode: u32| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for client in ["oc", "kubectl"] {
        put(
            home.join(".local/bin").join(client),
            &format!(
                "#!/bin/sh\necho \"{client} $*\" >> \"$HOME/queries\"\ncase \"$*\" in\n *nodes*) printf 'worker-1 Ready\\nworker-2 NotReady\\n' ;;\n *) exit 1 ;;\nesac\n"
            ),
            0o700,
        );
    }
    let ssh = n.inner.join("fake-ssh");
    put(
        ssh.clone(),
        "#!/bin/sh\necho \"$*\" >> \"$HOME/ssh-args\"\necho FAKE-SSH\nexec /bin/sh\n",
        0o700,
    );
    write_config(&n.inner, &format!("ssh = \"{}\"\n", ssh.display()));
    let inventory = n.inner.join("muster/inventory.yaml");
    let sample = include_str!("../../../examples/inventory.example.yaml")
        .replace("environment: lab", "environment: production");
    put(inventory.clone(), &sample, 0o600);
    let quiet = |n: &Nested| {
        assert!(!home.join("queries").exists() && !home.join("ssh-args").exists());
        assert!(!n.inner.join("muster/live.sock").exists());
        let dir = n.inner.join("muster/workspaces");
        assert!(!dir.exists() || std::fs::read_dir(dir).unwrap().next().is_none());
    };
    // Nothing runs without a terminal, with bad values or after "no".
    let host = "demo-lab/worker-0";
    for args in [
        &["incident", "oc", "demo", "apps", host][..],
        &["incident", "oc", "de;mo", "apps"],
        &["incident", "oc", "demo", "apps", "demo-lab/none"],
        &["incident", "oc", "demo", "apps", host, host],
        &["incident", "--kubeconfig", "here", "oc", "demo", "apps"],
        &["incident", "oc", "demo"],
    ] {
        assert!(!n.cli(args).0, "{args:?}");
    }
    let command = format!("clear; m -s live incident oc demo apps {host}\r");
    n.client.keys(&command);
    n.client.wait_for("Open it?");
    let shown = n.client.text();
    for part in [
        "PRODUCTION",
        "192.0.2.14",
        "gateway.example.invalid",
        "context demo",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    n.client.keys("\r");
    n.client.wait_for("nothing was started");
    quiet(&n);
    n.client.keys("clear\r");
    n.client.settle();
    n.client.keys(&command);
    n.client.wait_for("Open it?");
    put(
        inventory.clone(),
        &sample.replace("192.0.2.14", "192.0.2.99"),
        0o600,
    );
    n.client.keys("y\r");
    n.client.wait_for("the inventory changed");
    quiet(&n);
    n.client.keys("clear\r");
    n.client.settle();
    put(inventory, &sample, 0o600);
    n.client.keys(&command);
    n.client.wait_for("Open it?");
    n.client.keys("y\r");
    n.client.wait_for("with 2 tabs");
    let lines = |file: &str, count: usize| {
        let start = Instant::now();
        loop {
            let text = std::fs::read_to_string(home.join(file)).unwrap_or_default();
            if text.lines().count() >= count {
                break text;
            }
            assert!(start.elapsed() < Duration::from_secs(8), "{file}: {text}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let mut plans = Vec::new();
    for kind in ["health", "warnings"] {
        plans.push(
            n.cli(&["kube", "plan", "oc", "demo", "apps", kind])
                .1
                .trim()
                .to_string(),
        );
    }
    let ran = lines("queries", 2);
    let mut ran: Vec<_> = ran.lines().collect();
    ran.sort();
    plans.sort();
    assert_eq!(ran, plans);
    assert!(lines("ssh-args", 1).contains("192.0.2.14"));
    n.client.keys("clear; m -s live attach\r");
    n.client.wait_for("WORKSPACES");
    n.client.keys("\x02\x021");
    n.client.wait_for("Node health, whole cluster");
    n.client.wait_for("Not available: cluster query failed");
    let text = n.client.text();
    assert!(
        text.find("worker-2 NotReady") < text.find("worker-1 Ready"),
        "{text}"
    );
    n.client.keys("echo still-a-$((40+2))\r");
    n.client.wait_for("still-a-42");
    let layout = n.inner.join("state/muster/live.layout.toml");
    let start = Instant::now();
    while !layout.exists() {
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved = std::fs::read_to_string(&layout).unwrap();
    assert!(
        !saved.contains("__snapshot") && !saved.contains("health"),
        "{saved}"
    );
    // After a crash the checks are plain shells and SSH waits.
    let s = UnixStream::connect(muster_proto::session_socket(&n.inner, "live")).unwrap();
    let pid = rustix::net::sockopt::socket_peercred(&s).unwrap().pid;
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    n.client.wait_for("lost the connection");
    n.client.keys("clear; m -s live\r");
    n.client.wait_for("WORKSPACES");
    n.client.settle();
    assert_eq!(lines("queries", 2).lines().count(), 2);
    assert_eq!(lines("ssh-args", 1).lines().count(), 1);
    // A file written by hand cannot ask for the same thing.
    let by_hand = "[incident]\nclient = \"oc\"\ncontext = \"demo\"\nnamespace = \"apps\"\nvia = \"\"\nstamp = \"\"\nkubeconfig = \"\"\nhosts = []\n";
    put(
        n.inner.join("muster/workspaces/incident-1.toml"),
        by_hand,
        0o600,
    );
    let (ok, out) = n.cli(&["open", "incident-1"]);
    assert!(!ok || out.contains("error"), "{out}");
    n.detach();
    n.client
        .keys("clear; m -s live incident kubectl demo apps\r");
    n.client.wait_for("Open it?");
    n.client.keys("y\r");
    n.client.wait_for("with 1 tabs");
    let ran = lines("queries", 4);
    assert_eq!(ran.lines().filter(|l| l.starts_with("kubectl ")).count(), 2);
}

#[test]
fn ns_36_health_is_parallel_bounded_and_stops_with_ctrl_c() {
    let s = server("ns36");
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    silent.set_nonblocking(true).unwrap();
    let port = silent.local_addr().unwrap().port();
    let mut text = String::from("version: 1\nclusters:\n  lab:\n    hosts:\n");
    for i in 0..9 {
        text += &format!(
            "      h{i}:\n        machine: m{i}\n        role: worker\n        address: 127.0.0.1\n        port: {port}\n        jump_host: none\n"
        );
    }
    std::fs::write(s.dir.join("muster/inventory.yaml"), text).unwrap();
    for jobs in ["0", "33", "x"] {
        assert!(!muster(&s.dir, &["fleet", "health", "lab", "--jobs", jobs]).0);
    }
    // One stage of nine hosts has one deadline, not nine.
    let start = Instant::now();
    let (ok, out) = muster(&s.dir, &["fleet", "health", "lab", "--jobs", "9"]);
    assert!(!ok && start.elapsed() < Duration::from_secs(14), "{out}");
    for i in 0..9 {
        assert!(out.contains(&format!("lab/h{i} ")), "{out}");
    }
    let accepted = || std::iter::from_fn(|| silent.accept().ok()).collect::<Vec<_>>();
    assert_eq!(accepted().len(), 9);
    let mut a = attach(&s, hello(110, 24));
    a.wait_for("$");
    a.keys(&format!(
        "'{}' fleet health lab --jobs 3; echo stopped-$((40+2))\r",
        env!("CARGO_BIN_EXE_muster")
    ));
    std::thread::sleep(Duration::from_secs(2));
    let open = accepted();
    assert_eq!(open.len(), 3);
    a.keys("\x03");
    a.wait_for("$ ");
    let children = || {
        std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
            .filter(|c| String::from_utf8_lossy(c).contains(&port.to_string()))
            .count()
    };
    let start = Instant::now();
    while children() > 0 {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "ssh is still running"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(accepted().is_empty());
}

#[test]
fn ns_37_the_runbook_picker_shows_first_and_runs_once() {
    let s = server("ns37");
    let path = s.dir.join("muster/runbooks.yaml");
    let book = "lab/check: /usr/bin/tee -a marker\nlab/other: /usr/bin/false\n";
    // Shell syntax is refused when the file is read, before anything is shown.
    std::fs::write(&path, "lab/check: /usr/bin/id;id $HOME\n").unwrap();
    assert!(!muster(&s.dir, &["runbook", "list"]).0);
    std::fs::write(&path, book).unwrap();
    let marker = s.dir.join("marker");
    assert!(!muster(&s.dir, &["runbook", "pick"]).0);
    let mut a = attach(&s, hello(110, 24));
    a.wait_for("$");
    let pick = format!("clear; '{}' runbook pick\r", env!("CARGO_BIN_EXE_muster"));
    a.keys(&pick);
    a.wait_for("Runbooks  1/2");
    a.keys("q");
    a.settle();
    let mut choose = |answer: &str, edit: Option<&str>, expect: &str| {
        a.keys(&pick);
        a.wait_for("Runbooks  1/2");
        a.keys("/che\r\r");
        a.wait_for("Type lab/check to execute");
        assert!(a.text().contains("UNKNOWN target"), "{}", a.text());
        if let Some(text) = edit {
            std::fs::write(&path, text).unwrap();
        }
        a.keys(answer);
        a.wait_for(expect);
        a.settle();
        std::fs::write(&path, book).unwrap();
    };
    choose("lab/chec\r", None, "cancelled");
    choose(
        "lab/check\r",
        Some("lab/check: /usr/bin/id\n"),
        "runbooks.yaml changed",
    );
    assert!(!marker.exists());
    choose("lab/check\rone line\r\x04", None, "one line");
    assert_eq!(wait_file(&marker), "one line\n");
}

#[test]
fn sidebar_fleet_actions() {
    let s = ssh_server("fleet-menu", "");
    let mut a = attach(
        &s,
        Hello {
            show_fleet: true,
            ..hello(150, 40)
        },
    );
    let config = include_str!("../../../examples/inventory.example.yaml").replacen(
        "    hosts:",
        "    kubernetes:\n      client: oc\n      context: lab-admin\n    hosts:",
        1,
    );
    std::fs::write(s.dir.join("muster/inventory.yaml"), config).unwrap();
    let oc = s.dir.join(".local/bin/oc");
    std::fs::create_dir_all(oc.parent().unwrap()).unwrap();
    std::fs::write(&oc, "#!/bin/sh\necho TEST-OC \"$@\"\n").unwrap();
    std::fs::set_permissions(&oc, std::fs::Permissions::from_mode(0o700)).unwrap();
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.wait_for("demo-lab");
    let row = a
        .screen
        .iter()
        .position(|line| line.contains("demo-lab"))
        .unwrap()
        + 1;
    let click = format!("\x1b[<2;4;{row}M\x1b[<2;4;{row}m");
    a.keys(&click);
    a.wait_for("Fleet dashboard");
    a.keys("n");
    a.wait_for("TEST-OC --context=lab-admin --namespace=default --request-timeout=12s get nodes");
    a.keys("\r");
    a.settle();
    a.keys(&click);
    a.wait_for("Open grid");
    a.keys("g");
    a.wait_for("master-0 rack-a02");
    a.wait_for("worker-0 rack-a05");
}

#[test]
fn fleet_menu_every_option() {
    // Loopback refusal exercises the real OpenSSH error path without touching user hosts.
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    for key in [
        "f", "h", "k", "i", "r", "t", "o", "n", "p", "c", "e", "d", "b", "g", "cancel",
    ] {
        eprintln!("checking fleet option {key}");
        let s = ssh_server(&format!("menu-{key}"), "");
        let mut a = attach(
            &s,
            Hello {
                show_fleet: true,
                ..hello(160, 40)
            },
        );
        let config = format!(
            "version: 1\nclusters:\n  lab:\n    port: {port}\n    kubernetes:\n      client: oc\n      context: fixture\n      kubeconfig: /tmp/fixture\n    hosts:\n      one:\n        machine: rack-a\n        address: 127.0.0.1\n        role: worker\n      two:\n        machine: rack-b\n        address: 127.0.0.1\n        role: control-plane\n"
        );
        std::fs::write(s.dir.join("muster/inventory.yaml"), config).unwrap();
        std::fs::write(s.dir.join(".ssh/known_hosts"), "").unwrap();
        std::fs::write(
            s.dir.join("muster/runbooks.yaml"),
            "lab/check: /bin/echo checked\n",
        )
        .unwrap();
        let oc = s.dir.join(".local/bin/oc");
        std::fs::create_dir_all(oc.parent().unwrap()).unwrap();
        std::fs::write(
            &oc,
            r#"#!/bin/sh
echo "$*" >> "$HOME/queries"
case "$*" in
 *"get namespaces"*) printf 'NAME STATUS\napps Active\n' ;;
 *"get pods"*) printf 'NAME READY STATUS\napi-0 1/1 Running\n' ;;
 *) echo "fixture-result $*" ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&oc, std::fs::Permissions::from_mode(0o700)).unwrap();
        a.prefix("R");
        a.wait_bar("config reloaded");
        a.wait_for("rack-a");
        let row = a
            .screen
            .iter()
            .position(|line| line.contains("lab"))
            .unwrap()
            + 1;
        a.keys(&format!("\x1b[<2;4;{row}M\x1b[<2;4;{row}m"));
        a.wait_for("Fleet dashboard");
        assert!(!s.dir.join("queries").exists());
        if key == "cancel" {
            a.keys("\r");
            a.settle();
            assert!(!a.text().contains("Fleet dashboard"));
            continue;
        }
        if key == "i" {
            let y = a
                .screen
                .iter()
                .position(|l| l.contains("i Inventory"))
                .unwrap()
                + 1;
            a.keys(&format!("\x1b[<0;7;{y}M\x1b[<0;7;{y}m"));
        } else {
            a.keys(key);
        }
        match key {
            "f" => {
                a.wait_for("0/2 probes succeeded");
                a.keys("r\r");
                a.settle();
                a.wait_for("Refresh");
            }
            "h" => {
                a.wait_for("2 of 2 checks failed");
                a.wait_for("lab/one");
            }
            "k" => {
                a.wait_for("Skipped 2 failed checks");
                assert_eq!(
                    std::fs::read_to_string(s.dir.join(".ssh/known_hosts")).unwrap(),
                    ""
                );
            }
            "i" => {
                a.wait_for("Address: 127.0.0.1");
            }
            "r" => {
                a.wait_for("lab/two");
                a.keys("control-plane\t\x07");
                a.wait_for("FAKE-SSH");
                assert_eq!(wait_file(&s.dir.join("ssh-args")).lines().count(), 1);
            }
            "t" => {
                a.wait_for("2 lab/two");
                a.wait_for("FAKE-SSH");
            }
            "g" => {
                a.wait_for("FAKE-SSH");
                a.settle();
                assert_eq!(a.text().matches("FAKE-SSH").count(), 2, "{}", a.text());
            }
            "b" => {
                a.wait_for("lab/check");
                a.keys("\r");
                a.wait_for("Type lab/check to execute");
                a.keys("lab/check\r");
                a.wait_for("Enter to close");
            }
            _ => {
                if !matches!(key, "n" | "c") {
                    a.wait_for("fixture · namespace");
                    a.keys("\r");
                }
                a.wait_for(match key {
                    "o" => "metrics pods",
                    "p" => "api-0 1/1 Running",
                    "d" => "-- nodes --",
                    "n" => "get nodes",
                    "c" => "get clusteroperators",
                    "e" => "get events",
                    _ => unreachable!(),
                });
                let calls = wait_file(&s.dir.join("queries"));
                assert!(
                    calls
                        .lines()
                        .all(|l| l.starts_with("--kubeconfig=/tmp/fixture --context=fixture "))
                );
                if key == "d" {
                    assert_eq!(calls.lines().count(), 7);
                }
            }
        }
    }
}

#[test]
fn fleet_picker_filters_multiple_clusters_without_sidebar() {
    let s = ssh_server("pick15", "");
    let mut a = attach(&s, hello(120, 30));
    let mut data = include_str!("../../../examples/inventory.example.yaml").to_owned();
    data.push_str("  west:\n    kubernetes:\n      client: kubectl\n      context: fixture\n");
    std::fs::write(s.dir.join("muster/inventory.yaml"), data).unwrap();
    a.prefix("R");
    a.wait_bar("config reloaded");
    a.prefix("a");
    a.wait_for("Choose fleet (2)");
    a.wait_for("5 SSH hosts");
    a.keys("WEST");
    a.wait_for("Choose fleet (1)");
    a.keys("\r");
    a.wait_for("Cancel · west");
    assert!(!a.text().contains("Open grid"));
    a.keys("\x1b");
    a.settle();
    a.prefix("a");
    a.wait_for("Choose fleet (2)");
    a.keys("demo\r");
    a.wait_for("Open grid");
    a.keys("r");
    a.wait_for("master-0");
    assert!(!a.text().contains("west · kubectl"));
}

#[test]
fn first_run_sidebar_wizard_and_kube_only_cluster() {
    let s = server_with("first15", "");
    let mut a = attach(
        &s,
        Hello {
            show_fleet: true,
            ..hello(140, 32)
        },
    );
    a.wait_for("+ Add cluster");
    let row = a
        .screen
        .iter()
        .position(|line| line.contains("+ Add cluster"))
        .unwrap()
        + 1;
    a.keys(&format!("\x1b[<0;4;{row}M\x1b[<0;4;{row}m"));
    a.wait_for("Import kubeconfig context");
    a.keys("2\rlab\roc\r\rfixture\rs\r");
    a.wait_for("then R to reload");
    a.keys("\r");
    a.settle();
    a.prefix("R");
    a.wait_for("lab · oc");
    let row = a
        .screen
        .iter()
        .position(|line| line.contains("lab · oc"))
        .unwrap()
        + 1;
    a.keys(&format!("\x1b[<2;4;{row}M\x1b[<2;4;{row}m"));
    a.wait_for("Test connections");
    assert!(!a.text().contains("Open grid"));
    a.keys("\r");
    a.prefix("F");
    // The confirmation frame follows the preference write, even on a busy runner.
    a.wait_bar("Clusters hidden");
    assert!(!a.text().contains("CLUSTERS"));
    let pref = s.dir.join("muster/fleet.visible");
    assert_eq!(std::fs::read_to_string(&pref).unwrap().trim(), "off");
    a.prefix("F");
    a.wait_bar("Clusters shown");
    assert!(a.text().contains("CLUSTERS"));
    assert_eq!(std::fs::read_to_string(&pref).unwrap().trim(), "on");
    assert!(
        muster(&s.dir, &["inventory", "list"])
            .1
            .contains("context fixture")
    );
}

#[test]
fn onboarding_preserves_inventory_and_validates_replacements() {
    let s = server_with("upgrade15", "");
    let inv = s.dir.join("muster/inventory.yaml");
    let sample = include_str!("../../../examples/inventory.example.yaml");
    assert!(
        muster(&s.dir, &["inventory", "path"])
            .1
            .contains(inv.to_str().unwrap())
    );
    assert!(muster(&s.dir, &["inventory", "init"]).0);
    assert!(!muster(&s.dir, &["inventory", "init"]).0);
    let src = s.dir.join("invalid.yaml");
    std::fs::write(&src, "bad").unwrap();
    assert!(!muster(&s.dir, &["inventory", "import", src.to_str().unwrap()]).0);
    assert_eq!(std::fs::read_to_string(&inv).unwrap(), sample);
    assert!(muster(&s.dir, &["runbook", "init"]).0);
    assert!(!muster(&s.dir, &["runbook", "init"]).0);
    assert!(
        muster(&s.dir, &["config", "status"])
            .1
            .contains("5 SSH hosts")
    );
    assert!(muster(&s.dir, &["config", "backup"]).0);
    let dir = std::fs::read_dir(s.dir.join("muster/backups"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        std::fs::read_to_string(dir.join("inventory.yaml")).unwrap(),
        sample
    );
    assert_eq!(
        std::fs::metadata(dir.join("runbooks.yaml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn guided_cluster_and_runbook_setup_from_keyboard() {
    let s = server_with("mixed15", "");
    let mut a = attach(
        &s,
        Hello {
            show_fleet: true,
            ..hello(140, 40)
        },
    );
    a.wait_for("+ Add cluster");
    let row = a
        .screen
        .iter()
        .position(|line| line.contains("+ Add cluster"))
        .unwrap()
        + 1;
    a.keys(&format!("\x1b[<0;4;{row}M\x1b[<0;4;{row}m"));
    a.wait_for("Import SSH aliases");
    a.keys("3\rlab\rdev\rwest\r\roperator\rjump\r192.0.2.10\rserver\r\r\r\roc\rjump\r/tmp/config\radmin\rs\r");
    a.wait_for("then R to reload");
    let inv = std::fs::read_to_string(s.dir.join("muster/inventory.yaml")).unwrap();
    let hosts = muster_server::inventory::parse(&inv).unwrap();
    assert_eq!(
        hosts["lab/jump"]
            .kubernetes
            .as_ref()
            .unwrap()
            .via
            .as_deref(),
        Some("lab/jump")
    );
    a.keys("\r");
    a.settle();
    a.prefix("R");
    a.wait_for("jump");
    let row = a
        .screen
        .iter()
        .position(|line| line.contains("lab"))
        .unwrap()
        + 1;
    a.keys(&format!("\x1b[<2;4;{row}M\x1b[<2;4;{row}m"));
    a.wait_for("Fleet dashboard");
    a.keys("b");
    a.wait_for("No runbooks for lab");
    a.keys("a\rcheck\r/bin/echo ok\r");
    a.wait_for("Enter to close");
    assert!(muster(&s.dir, &["runbook", "list"]).1.contains("lab/check"));
}
