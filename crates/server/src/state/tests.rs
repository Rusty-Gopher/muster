use super::tab::short_title;
use super::*;
use std::sync::mpsc::Receiver;

fn pane(id: u64, setup: &[u8]) -> (PaneRt, Receiver<queue::Write>) {
    let (input, rx) = queue::channel(64);
    let mut term = Pane::new(76, 29, 100);
    term.feed(setup);
    let master = OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
    (
        PaneRt {
            id,
            term,
            master,
            input,
            title: String::new(),
            pid: 0,
            alive: Arc::new(AtomicBool::new(true)),
            status: Status::Unknown,
            status_since: Instant::now(),
            host: None,
            dead: false,
            active: false,
            last_output: Instant::now(),
            name: None,
            dir: None,
            snapshot: false,
        },
        rx,
    )
}

fn state(setup: &[u8]) -> (State, Receiver<queue::Write>) {
    let mut s = State::new(Config::default());
    s.size = (100, 30);
    let (p, rx) = pane(1, setup);
    s.workspaces.push(Workspace {
        name: "main".into(),
        tabs: vec![Tab::new(p)],
        active: 0,
    });
    (s, rx)
}

#[test]
fn sr_08_clipboard_requests_require_opt_in_and_expire() {
    let (mut s, _rx) = state(b"");
    let request = || Notes {
        copy: Some("hello".into()),
        ..Notes::default()
    };
    s.note(1, request());
    assert!(s.pending_clip.is_none());
    s.config.osc52_write = true;
    s.note(1, request());
    assert!(s.message.as_deref().unwrap().contains("ctrl+b Y"));
    s.pending_clip.as_mut().unwrap().1 -= Duration::from_secs(31);
    assert!(s.settle_activity());
    assert!(s.pending_clip.is_none() && s.message.is_none());
    s.note(1, request());
    s.apply_config(Config::default());
    assert!(s.pending_clip.is_none());
}

#[test]
fn nfr_06_hidden_tabs_share_history_until_closed() {
    let (mut s, _rx) = state(b"");
    s.size = (120, 24);
    s.sidebar = false;
    for id in 2..=20 {
        s.workspaces[0].tabs.push(Tab::new(pane(id, b"").0));
    }
    s.apply_config(Config {
        scrollback_mib: 1,
        scrollback: 100_000,
        sidebar: false,
        ..Config::default()
    });
    let lines = b"line\r\n".repeat(500);
    for tab in &mut s.workspaces[0].tabs {
        let term = &mut tab.panes[0].term;
        term.feed(&lines);
        assert_eq!(term.history(), (1 << 20) / 20 / (120 * 32 + 64));
    }
    for id in 2..=20 {
        s.remove_pane(id);
    }
    let term = &mut s.focused_mut().unwrap().term;
    term.feed(&lines);
    assert_eq!(term.history(), (1 << 20) / (120 * 32 + 64));
    s.apply_config(Config {
        scrollback: 5,
        ..Config::default()
    });
    assert_eq!(s.focused().unwrap().term.history(), 5);
}

fn click(s: &mut State, button: u16, x: u16, y: u16) {
    s.on_tokens(
        vec![Token::Mouse(Mouse {
            button,
            x,
            y,
            release: false,
        })],
        &mut |_, _| Err(io::Error::other("no")),
    );
}

#[test]
fn tr_17_shell_titles_are_shortened_to_the_folder() {
    for (title, label) in [
        ("me@box: ~/src/app", "app"),
        ("me@box: ~", "~"),
        ("me@box: /", "/"),
        ("me@box: /srv/www/", "www"),
        ("✳ Claude Code", "✳ Claude Code"),
        ("vim: notes.txt", "vim: notes.txt"),
        ("a b@c: /x/y", "a b@c: /x/y"),
    ] {
        assert_eq!(short_title(title), label, "{title}");
    }
}

#[test]
fn current_tab_reclaims_activity_marker_before_the_cleanup_tick() {
    let (mut s, _rx) = state(b"");
    s.size = (22, 20);
    for id in 2..=5 {
        s.workspaces[0].tabs.push(Tab::new(pane(id, b"").0));
    }
    let ws = &mut s.workspaces[0];
    ws.active = 2;
    ws.tabs[2].name = Some("a-very-long-production-name".into());
    let title = |s: &State| {
        crate::compose::tabbar_items(s)
            .into_iter()
            .find(|i| i.hit == TabHit::Tab(2))
            .unwrap()
            .text
    };
    let before = title(&s);
    assert!(before.contains(" 3 a-very-long-p"));
    s.focused_mut().unwrap().active = true;
    assert_eq!(title(&s), before);
    s.focused_mut().unwrap().status = Status::Blocked;
    assert!(title(&s).contains("! 3"));
}

#[test]
fn sidebar_prioritizes_waiting_panes_and_clicks_the_displayed_entry() {
    let (mut s, _rx) = state(b"");
    s.focused_mut().unwrap().status = Status::Working;
    let mut waiting = pane(2, b"").0;
    waiting.status = Status::Blocked;
    waiting.name = Some("review".into());
    s.workspaces[0].tabs.push(Tab::new(waiting));
    s.config.themes[s.config.preset].ascii_marks = true;
    let screen = crate::compose::compose(&s);
    let row = |y: usize| {
        screen.lines[y]
            .iter()
            .take(23)
            .map(|c| c.ch)
            .collect::<String>()
    };
    assert!(row(7).contains("! review"));
    assert_eq!(
        screen.lines[7][1].fg,
        s.config.themes[s.config.preset].waiting
    );
    assert!(row(8).contains("Needs input"));
    assert!(row(10).contains("* shell"));
    click(&mut s, 0, 4, 8);
    assert_eq!(s.focused().unwrap().id, 2);
    s.size.1 = 9;
    assert_eq!(s.sidebar_agents(s.area()).count(), 1);
    s.size.1 = 8;
    assert_eq!(s.sidebar_agents(s.area()).count(), 0);
    s.size = (100, 24);
    s.config.sidebar_width = 10;
    assert_eq!(s.sidebar_agents(s.area()).count(), 0);
    let screen = crate::compose::compose(&s);
    assert_eq!(screen.lines[0][9].ch, '│');
    assert_eq!(s.area().h, 22);
    s.size.1 = 23;
    assert_eq!(s.area().h, 22);
}

#[test]
fn fr_08_mouse_is_moved_into_pane_coordinates() {
    let (mut s, rx) = state(b"\x1b[?1000h\x1b[?1006h");
    assert_eq!(
        s.area(),
        Rect {
            x: 24,
            y: 1,
            w: 76,
            h: 28
        }
    );
    click(&mut s, 0, 30, 6);
    assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[<0;7;6M");
    let (mut s, rx) = state(b"\x1b[?1000h");
    click(&mut s, 0, 24, 1);
    assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[M !!");
}

#[test]
fn fr_08_mouse_outside_the_pane_or_unasked_for_is_not_sent() {
    let (mut s, rx) = state(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
    for (button, x, y) in [
        (0, 100, 5),
        (0, 30, 0),
        (0, 500, 5),
        (0, 30, 29),
        (0, 30, 30),
        (0, 30, 400),
        (0, 3, 20),
        (35, 30, 5),
    ] {
        click(&mut s, button, x, y);
        assert!(rx.try_recv().is_err(), "{button} {x} {y}");
    }
    click(&mut s, 32, 30, 5);
    assert!(rx.try_recv().is_ok());
    let (mut s, rx) = state(b"");
    click(&mut s, 0, 30, 5);
    click(&mut s, 32, 30, 5);
    assert!(rx.try_recv().is_err());
    let (mut s, rx) = state(b"\x1b[?1003h\x1b[?1006h");
    click(&mut s, 35, 30, 6);
    assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[<35;7;6M");
}

#[test]
fn sr_04_a_prompt_does_not_carry_over_when_its_pane_closes() {
    let (mut s, _rx) = state(b"");
    let (second, _rx2) = pane(2, b"");
    s.workspaces[0].tabs.push(Tab::new(second));
    s.workspaces[0].active = 1;
    s.ui = Ui::Prompt(Prompt::RenameTab, "wrong".into());
    assert!(!s.remove_pane(2));
    assert_eq!(s.ui, Ui::Normal);
    s.on_tokens(vec![Token::Raw(b"\r".to_vec())], &mut |_, _| {
        Err(io::Error::other("no"))
    });
    assert_eq!(s.workspaces[0].tabs[0].name, None);

    s.ui = Ui::Copy;
    s.copy.anchor = Some((-5, 3));
    assert!(s.remove_pane(1));
    assert_eq!((s.ui.clone(), s.copy.anchor), (Ui::Normal, None));
}

#[test]
fn tr_13_a_reaped_shell_is_never_signalled_by_its_old_pid() {
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let (mut p, _rx) = pane(1, b"");
    p.pid = child.id();
    p.alive.store(false, Ordering::SeqCst);
    p.hang_up();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(child.try_wait().unwrap().is_none());
    p.alive.store(true, Ordering::SeqCst);
    p.hang_up();
    assert!(!child.wait().unwrap().success());
}

#[test]
fn theme_preview_wraps_and_cancel_restores_the_original() {
    let (mut s, _) = state(b"");
    s.config = Config::parse("[theme]\naccent=11").unwrap();
    let original = s.theme().clone();
    let mut fx = Vec::new();
    s.run(Action::ThemePicker, &mut no_spawn, &mut fx);
    s.key(Key::Up, &mut no_spawn, &mut fx);
    assert_eq!(s.theme(), &s.config.themes[3]);
    assert_ne!(s.theme().bar_bg, original.bar_bg);
    assert_eq!(s.theme().accent, original.accent);
    s.key(Key::Esc, &mut no_spawn, &mut fx);
    assert_eq!(s.theme(), &original);
    assert!(fx.is_empty());
}

#[test]
fn ns_06_palette() {
    let (mut s, _) = state(b"");
    assert!(s.commands("close_tab").is_empty());
    s.ui = Ui::Goto {
        filter: ">help".into(),
        sel: 0,
    };
    s.key(Key::Enter, &mut no_spawn, &mut vec![]);
    assert!(matches!(s.ui, Ui::Help { .. }));
}
#[test]
fn ns_05_search_and_jump() {
    let (mut s, _) = state(b"hello world");
    s.ui = Ui::Goto {
        filter: "/world".into(),
        sel: 0,
    };
    s.key(Key::Enter, &mut no_spawn, &mut vec![]);
    while s.search_step() {}
    s.key(Key::Enter, &mut no_spawn, &mut vec![]);
    assert_eq!(s.ui, Ui::Copy);
    assert_eq!(s.copy.col, 6);
    assert_eq!(
        State::match_col(&s.focused().unwrap().term, -5000, "world"),
        None
    );
}
#[test]
fn ns_15_scoped_and_fair_search() {
    let (mut s, _) = state(&b"hit\r\n".repeat(120));
    let (p, _rx) = pane(2, b"hit");
    s.workspaces.push(Workspace {
        name: "other".into(),
        tabs: vec![Tab::new(p)],
        active: 0,
    });
    for key in [Key::Enter, Key::Ctrl('w')] {
        s.ui = Ui::Goto {
            filter: "/hit".into(),
            sel: 0,
        };
        s.key(key, &mut no_spawn, &mut vec![]);
        while s.search_step() {}
        let Ui::Matches { hits, pending, .. } = &s.ui else {
            panic!()
        };
        assert_eq!(hits.len(), 100);
        assert!(pending.is_empty());
        assert_eq!(hits.iter().any(|h| h.0 == 2), key == Key::Enter);
    }
    s.focused_mut().unwrap().term.feed(b"\x1b[2J\x1b[3J");
    s.key(Key::Enter, &mut no_spawn, &mut vec![]);
    assert_eq!(s.message.as_deref(), Some("match unavailable"));
}

#[test]
fn ns_11_selected_host_and_workspace_stay_visible() {
    let (mut s, _) = state(b"");
    s.size = (32, 6);
    for i in 1..10 {
        s.workspaces.push(Workspace {
            name: format!("project{i}"),
            tabs: vec![],
            active: 0,
        });
    }
    let visible = |s: &State, needle: &str| {
        crate::compose::compose(s).lines.iter().any(|row| {
            row.iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains(needle)
        })
    };
    s.ui = Ui::Picker(9);
    assert!(visible(&s, "project9"));
    s.ui = Ui::Hosts {
        selected: vec![],
        details: false,
        all: (0..10).map(|i| format!("host{i}")).collect(),
        filter: String::new(),
        sel: 9,
    };
    assert!(visible(&s, "host9"));
    s.workspaces[0].tabs[0].panes[0].status = Status::Blocked;
    s.ui = Ui::Goto {
        filter: "@".into(),
        sel: 0,
    };
    assert!(visible(&s, "WAIT 0m #1 shell"));
}
#[test]
fn ns_21_completion_is_opt_in_hidden_and_limited() {
    let (mut s, _) = state(b"");
    let (other, _) = pane(2, b"");
    s.workspaces[0].tabs.push(Tab::new(other));
    let event = || Notes {
        completed: true,
        ..Notes::default()
    };
    assert!(!s.note(2, event()).bell);
    s.config.completion_alerts = true;
    assert!(!s.note(1, event()).bell);
    assert!(s.note(2, event()).bell);
    assert!(!s.note(2, event()).bell);
    assert_eq!(s.workspaces[0].tabs[1].status(), Status::Unknown);
}
#[test]
fn ns_23_bounded_history_discards_forward_branch() {
    let (mut s, _) = state(b"");
    for id in 1..=64 {
        s.remember(id);
    }
    assert_eq!(s.history.len(), 32);
    assert_eq!(s.history.front(), Some(&33));
    s.position = 2;
    s.remember(99);
    assert_eq!(s.history, VecDeque::from([33, 34, 35, 99]));
    assert!(!s.host_matches("devbox", "db"));
    assert!(!s.host_matches("db", "!"));
}
#[test]
fn ns_02_agent_filter() {
    let (mut s, _) = state(b"");
    assert!(s.goto_entries("@").is_empty());
    s.workspaces[0].tabs[0].panes[0].status = Status::Blocked;
    assert!(s.goto_entries("@blocked")[0].0.contains("Blocked"));
    assert!(s.goto_entries("@done").is_empty());
    s.workspaces[0].name = "done".into();
    assert!(s.goto_entries("@done").is_empty());
    let (mut second, _rx) = pane(2, b"");
    second.status = Status::Working;
    second.name = Some("blocked".into());
    s.workspaces[0].tabs.insert(0, Tab::new(second));
    assert_eq!(s.goto_entries("@")[0].1.2, 1);
    assert_eq!(s.goto_entries("@blocked").len(), 1);
    assert_eq!(s.goto_entries("@working blk")[0].1.2, 2);
    s.workspaces[0].tabs[0].panes[0].dead = true;
    assert_eq!(s.goto_entries("@").len(), 1);
}
#[test]
fn fr_25_fuzzy_matches_letters_in_order() {
    assert!(
        fuzzy("", "anything")
            && fuzzy("mst", "main / 1 muster")
            && fuzzy("M 1", "main / 1 x")
            && fuzzy("日", "日本")
    );
    assert!(!fuzzy("tsm", "muster") && !fuzzy("mm", "m") && !fuzzy("x", ""));
}

fn no_spawn(_: &State, _: Launch) -> io::Result<PaneRt> {
    Err(io::Error::other("no"))
}

fn press(button: u16, x: u16, y: u16, release: bool) -> Token {
    Token::Mouse(Mouse {
        button,
        x,
        y,
        release,
    })
}

fn long() -> Vec<u8> {
    (1..=90)
        .map(|n| format!("row{n}"))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes()
}

#[test]
fn tr_11_scroll_keys_move_the_view_and_send_nothing() {
    let (mut s, rx) = state(&long());
    let mut at = |k| {
        s.on_tokens(vec![Token::Scroll(k)], &mut no_spawn);
        s.focused().unwrap().term.offset()
    };
    assert_eq!(at(Scroll::PageUp), 28);
    assert_eq!(at(Scroll::PageUp), 56);
    assert_eq!(at(Scroll::PageDown), 28);
    assert_eq!(at(Scroll::Top), 61);
    assert_eq!(at(Scroll::Bottom), 0);
    assert!(rx.try_recv().is_err());
}

#[test]
fn tr_11_scroll_keys_go_to_a_full_screen_program() {
    let (mut s, rx) = state(b"\x1b[?1049h");
    s.on_tokens(vec![Token::Scroll(Scroll::PageUp)], &mut no_spawn);
    assert_eq!(rx.try_recv().unwrap().bytes, b"\x1b[5;2~");
}

#[test]
fn tr_11_scroll_keys_move_by_pages_in_copy_mode() {
    let (mut s, rx) = state(&long());
    s.on_tokens(
        vec![
            Token::Prefix,
            Token::Raw(b"[".to_vec()),
            Token::Scroll(Scroll::Top),
        ],
        &mut no_spawn,
    );
    assert!(s.ui == Ui::Copy && s.focused().unwrap().term.offset() == 61);
    assert!(rx.try_recv().is_err());
}

#[test]
fn fr_08_the_badge_shows_the_position_and_a_click_returns() {
    let (mut s, rx) = state(&long());
    s.on_tokens(vec![Token::Scroll(Scroll::Top)], &mut no_spawn);
    let row: String = crate::compose::compose(&s).lines[1]
        .iter()
        .map(|c| c.ch)
        .collect();
    assert!(row.ends_with(" ↑ 61/61 "), "{row}");
    s.on_tokens(
        vec![press(0, 80, 1, false), press(0, 80, 1, true)],
        &mut no_spawn,
    );
    assert_eq!(s.focused().unwrap().term.offset(), 61);
    s.on_tokens(
        vec![press(0, 95, 1, false), press(0, 95, 1, true)],
        &mut no_spawn,
    );
    assert_eq!(s.focused().unwrap().term.offset(), 0);
    assert!(s.drag.is_none() && rx.try_recv().is_err());
}

#[test]
fn fr_08_a_selection_past_the_edge_scrolls_until_release() {
    let (mut s, _rx) = state(&long());
    s.edge_scroll();
    assert_eq!(s.focused().unwrap().term.offset(), 0);
    s.on_tokens(
        vec![press(0, 24, 2, false), press(32, 24, 0, false)],
        &mut no_spawn,
    );
    assert_eq!(s.edge(), Some(1));
    for _ in 0..40 {
        s.edge_scroll();
    }
    assert_eq!(s.edge(), None);
    let fx = s.on_tokens(vec![press(0, 24, 0, true)], &mut no_spawn);
    let [Effect::Copy(text)] = fx.as_slice() else {
        panic!("{fx:?}")
    };
    assert!(text.starts_with("row1\nrow2\n") && text.lines().count() == 63);
    assert!(s.edge().is_none());
    s.on_tokens(
        vec![press(0, 24, 9, false), press(32, 24, 29, false)],
        &mut no_spawn,
    );
    assert_eq!(s.edge(), Some(-1));
    s.end_drag();
    assert!(s.edge().is_none() && !s.selecting);
}

#[test]
fn fr_08_dragging_selects_text_and_copies_on_release() {
    let (mut s, rx) = state(b"hello world\r\nsecond line");
    let none = &mut |_: &State, _: Launch| -> io::Result<PaneRt> { Err(io::Error::other("no")) };
    let m = |button, x, y, release| {
        Token::Mouse(Mouse {
            button,
            x,
            y,
            release,
        })
    };
    assert!(s.on_tokens(vec![m(0, 30, 1, false)], none).is_empty());
    assert!(s.on_tokens(vec![m(32, 28, 2, false)], none).is_empty());
    assert!(s.selecting && s.copy.selection() == Some(((0, 6), (1, 4))));
    assert_eq!(
        s.on_tokens(vec![m(0, 28, 2, true)], none),
        vec![Effect::Copy("world\nsecon".into())]
    );
    assert!(!s.selecting && s.drag.is_none() && s.copy.anchor.is_none());
    assert!(
        s.on_tokens(vec![m(0, 30, 1, false), m(0, 30, 1, true)], none)
            .is_empty()
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn tr_18_sr_11_a_link_opens_only_after_ctrl_click_and_a_yes() {
    let (mut s, rx) =
        state(b"go to https://example.com/path now \x1b]8;;javascript:alert(1)\x07bad\x1b]8;;\x07");
    let none = &mut |_: &State, _: Launch| -> io::Result<PaneRt> { Err(io::Error::other("no")) };
    let m = |button, x| {
        Token::Mouse(Mouse {
            button,
            x,
            y: 1,
            release: false,
        })
    };
    assert!(
        s.on_tokens(
            vec![
                m(0, 24 + 10),
                Token::Mouse(Mouse {
                    button: 0,
                    x: 34,
                    y: 1,
                    release: true
                })
            ],
            none
        )
        .is_empty()
    );
    assert_eq!(s.ui, Ui::Normal);
    s.on_tokens(vec![m(16, 24 + 36)], none);
    assert_eq!(s.ui, Ui::Normal);
    s.on_tokens(vec![m(16, 24 + 10)], none);
    assert_eq!(s.ui, Ui::OpenLink("https://example.com/path".into()));
    assert!(
        s.on_tokens(vec![Token::Raw(b"n".to_vec())], none)
            .is_empty()
    );
    assert_eq!(s.ui, Ui::Normal);
    s.on_tokens(vec![m(16, 24 + 10)], none);
    assert!(
        s.on_tokens(vec![Token::Raw(b"\r".to_vec())], none)
            .is_empty()
    );
    s.on_tokens(vec![m(16, 24 + 10)], none);
    assert_eq!(
        s.on_tokens(vec![Token::Raw(b"y".to_vec())], none),
        vec![Effect::OpenLink("https://example.com/path".into())]
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn sr_04_keys_reach_only_the_focused_pane() {
    let (mut s, rx1) = state(b"");
    let (second, rx2) = pane(2, b"");
    s.workspaces[0].tabs.push(Tab::new(second));
    s.on_tokens(
        vec![Token::Raw(b"one".to_vec()), Token::Paste(b"p".to_vec())],
        &mut |_, _| Err(io::Error::other("no")),
    );
    s.on_tokens(
        vec![Token::Prefix, Token::Raw(b"2two".to_vec())],
        &mut |_, _| Err(io::Error::other("no")),
    );
    assert_eq!(
        rx1.try_iter().map(|w| w.bytes.clone()).collect::<Vec<_>>(),
        vec![b"one".to_vec(), b"p".to_vec()]
    );
    assert_eq!(
        rx2.try_iter().map(|w| w.bytes.clone()).collect::<Vec<_>>(),
        vec![b"two".to_vec()]
    );
}
