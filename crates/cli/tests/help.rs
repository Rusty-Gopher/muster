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
