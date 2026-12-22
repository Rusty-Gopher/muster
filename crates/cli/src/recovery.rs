//! Recovery never evaluates saved commands or reconnects SSH.
use std::os::unix::process::CommandExt;
use std::process::Command;

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

pub fn resume(agent: &str, id: Option<&str>) -> Result<String, String> {
    let flag = match agent {
        "codex" => "resume",
        "claude" => "--resume",
        _ => return Err("Choose codex or claude".into()),
    };
    if id.is_some_and(|s| !valid_id(s)) {
        return Err("Expected a session UUID".into());
    }
    // The agent owns the session database and verifies the ID in the current project.
    Err(Command::new(agent).arg(flag).args(id).exec().to_string())
}

#[test]
fn ns_09_reject_options_and_prompts() {
    assert!(valid_id("01900000-0000-7000-8000-0123456789ab"));
    for id in [
        "--last",
        "run a command",
        "",
        "01900000-0000-7000-8000-0123456789ax",
    ] {
        assert!(resume("codex", Some(id)).is_err());
    }
    assert!(resume("sh", None).is_err());
}
