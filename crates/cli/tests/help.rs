#[test]
fn fr_22_help_is_offline_and_invalid_arguments_fail() {
    let run = |args: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_muster"))
            .env_clear()
            .args(args.split_whitespace())
            .output()
            .unwrap()
    };
    for cmd in [
        "",
        "ls",
        "attach",
        "doctor",
        "kill-server",
        "open",
        "setup",
        "setup claude",
    ] {
        for flag in ["-h", "--help"] {
            for prefix in ["", "-s demo", "--session demo"] {
                let out = run(&format!("{prefix} {cmd} {flag}"));
                let text = String::from_utf8(out.stdout).unwrap();
                assert!(
                    out.status.success() && text.contains("Usage:") && text.contains(cmd),
                    "{cmd} {text}"
                );
            }
        }
    }
    for args in [
        "open",
        "open --bad",
        "ls extra",
        "setup other --help",
        "-s",
        "-s --help",
        "--session BAD ls",
        "unknown --help",
    ] {
        assert!(!run(args).status.success(), "{args}");
    }
}

#[test]
fn ns_33_a_build_outside_the_release_script_says_so() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_muster"))
        .arg("--version")
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let expected = match option_env!("MUSTER_RELEASE_BUILD") {
        Some(_) => format!("muster {version}\n"),
        None => format!("muster {version} (source build)\n"),
    };
    assert_eq!(text, expected);
}

#[test]
fn closed_output_pipe_exits_cleanly() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_muster"))
        .arg("--help")
        .stdout(writer)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
}
